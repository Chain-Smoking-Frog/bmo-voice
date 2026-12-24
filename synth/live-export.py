"""Exports the two models a live talk is heard by to one ONNX graph each that takes 16 kHz samples, front end
included, and checks each graph against the computation it replaces:

- the diarizer (Nemotron-3-Diarization): `samples` [1, length] to the logits [1, frames, 8] of eight voices for every
  10 ms, a voice speaking where its logit is above zero; the frames run a little past length/160;
- the sound tagger (zipformer on AudioSet): `samples` [1, length] to the probabilities [1, 527] of the AudioSet
  classes.

Run with torch, torchaudio, onnx, onnxruntime, librosa, soundfile and sherpa-onnx:
  python3 synth/live-export.py --embed embed.onnx --step step.int8.onnx --tagger model.int8.onnx \
    --labels class_labels_indices.csv --diarizer diarizer.onnx --sounds sounds.onnx <16 kHz wav>...
"""

import argparse
import os
import sys

import librosa
import numpy as np
import onnx
import onnxruntime
import sherpa_onnx
import soundfile
import torch
import torch.nn.functional as F
import torchaudio.compliance.kaldi as kaldi
import torchaudio.functional
from onnx import compose

from kaldi_fbank import FFT, FRAME, HOP, MELS, RATE, Fbank

CLASSES = 527
DIARIZER_MELS = 128
PREEMPHASIS = 0.97
LOG_GUARD = 2.0**-24
# The largest differences from the reference computation that pass. Both model files are int8 and amplify a change of
# 1e-5 in their features (to about one logit, or a few hundredths of a probability), so each front end is held to its
# reference's features, and the diarizer's graph to what the original files answer on the same features.
MOST_FEATURE_DIFFERENCE = 0.01
MOST_LOGIT_DIFFERENCE = 0.001
MOST_PROBABILITY_DIFFERENCE = 0.1


class NemoFeatures(torch.nn.Module):
    """NeMo's log-mel front end without normalisation: pre-emphasis over the whole sound, then centred frames of a
    periodic Hann window, the power spectrum and Slaney's mel bands."""

    def __init__(self):
        super().__init__()
        angle = (
            2
            * torch.pi
            * torch.outer(torch.arange(FFT // 2 + 1, dtype=torch.float64), torch.arange(FRAME, dtype=torch.float64))
            / FFT
        )
        window = torch.hann_window(FRAME, periodic=True, dtype=torch.float64)
        self.register_buffer("cos", (angle.cos() * window).float().unsqueeze(1))
        self.register_buffer("sin", (angle.sin() * window).float().unsqueeze(1))
        bank = torchaudio.functional.melscale_fbanks(
            FFT // 2 + 1, 0.0, RATE / 2, DIARIZER_MELS, RATE, norm="slaney", mel_scale="slaney"
        )
        self.register_buffer("bank", bank.T.contiguous())

    def forward(self, samples):
        x = torch.cat([samples[:, :1], samples[:, 1:] - PREEMPHASIS * samples[:, :-1]], dim=1).unsqueeze(1)
        real = F.conv1d(x, self.cos, stride=HOP, padding=FRAME // 2)
        imaginary = F.conv1d(x, self.sin, stride=HOP, padding=FRAME // 2)
        return torch.log(torch.matmul(self.bank, real**2 + imaginary**2) + LOG_GUARD).transpose(1, 2)


class TaggerFeatures(torch.nn.Module):
    """sherpa-onnx's default fbank: Kaldi's with snip-edges off, so the sound is mirrored past its ends."""

    LEFT = (FRAME - HOP) // 2
    RIGHT = 200

    def __init__(self):
        super().__init__()
        self.fbank = Fbank(-400.0)

    def forward(self, samples):
        mirrored = torch.cat(
            [samples[:, : self.LEFT].flip(1), samples, samples[:, -self.RIGHT :].flip(1)], dim=1
        )
        features = self.fbank(mirrored)
        lengths = torch.ones_like(features[:, :, 0], dtype=torch.int64).sum(dim=1)
        return features, lengths


def front_end(module, outputs, like):
    """`module` as an ONNX model of the IR and operator set of `like`, so the two compose."""
    opset = next(entry.version for entry in like.opset_import if entry.domain in ("", "ai.onnx"))
    path = f"{outputs[0]}.front.onnx"
    with torch.no_grad():
        torch.onnx.export(
            module.eval(),
            (torch.randn(1, 3 * RATE) * 0.1,),
            path,
            input_names=["samples"],
            output_names=outputs,
            dynamic_axes={"samples": {1: "length"}, **{name: {0: "batch"} for name in outputs[1:]}}
            | {outputs[0]: {1: "frames"}},
            opset_version=opset,
            dynamo=False,
        )
    model = onnx.load(path)
    os.remove(path)
    model.ir_version = like.ir_version
    return model


def chained(front, *stages):
    """`front` with each stage fed by the one before. What is already chained is renamed out of a stage's way, never
    the stage: a prefix does not reach the outer values a stage's subgraphs read."""
    model = front
    for number, (stage, feeds) in enumerate(stages):
        prefix = f"before{number}/"
        model = compose.add_prefix(model, prefix, rename_inputs=False)
        del stage.metadata_props[:]
        model = compose.merge_models(model, stage, io_map=[(prefix + given, taken) for given, taken in feeds])
    return model


def saved(model, path):
    onnx.checker.check_model(model)
    onnx.save(model, path)
    return session(path)


def session(path):
    return onnxruntime.InferenceSession(path, providers=["CPUExecutionProvider"])


def cuts(sounds):
    """Each sound, and stretches of them all joined at lengths that fall on and between the frames."""
    joined = np.concatenate(sounds)
    yield from sounds
    for length in (RATE // 2, RATE + 1, 2 * RATE + 79, 3 * RATE + 80, 7 * RATE + 777, 20 * RATE):
        yield np.resize(joined, length)


def nemo_reference(samples):
    emphasised = np.concatenate([samples[:1], samples[1:] - PREEMPHASIS * samples[:-1]])
    spectrum = librosa.stft(
        emphasised, n_fft=FFT, hop_length=HOP, win_length=FRAME, window="hann", center=True, pad_mode="constant"
    )
    bank = librosa.filters.mel(sr=RATE, n_fft=FFT, n_mels=DIARIZER_MELS, fmin=0.0, fmax=RATE / 2)
    return np.log(bank @ (np.abs(spectrum) ** 2) + LOG_GUARD).T.astype(np.float32)[None]


def check_diarizer(path, graph, front, embed, step, sounds):
    front, embed, step = session(front.SerializeToString()), session(embed), session(step)
    worst_feature, worst_logit, speaking = 0.0, 0.0, 0
    for samples in cuts(sounds):
        features = front.run(None, {"samples": samples[None]})[0]
        worst_feature = max(worst_feature, float(np.abs(features - nemo_reference(samples)).max()))
        embeds = embed.run(None, {embed.get_inputs()[0].name: features})[0]
        expected = step.run(None, {step.get_inputs()[0].name: embeds})[0]
        got = graph.run(None, {"samples": samples[None]})[0]
        if got.shape != expected.shape:
            sys.exit(f"{path} answers {got.shape} where the reference answers {expected.shape}")
        worst_logit = max(worst_logit, float(np.abs(got - expected).max()))
        speaking += int((got > 0).sum())
    found = f"worst feature difference {worst_feature:.4f}, worst logit difference {worst_logit:.4f}"
    if worst_feature > MOST_FEATURE_DIFFERENCE or worst_logit > MOST_LOGIT_DIFFERENCE or not speaking:
        sys.exit(f"{path} differs from the reference: {found}, {speaking} frames of speech")
    print(f"exported {path}: {found}")


def kaldi_reference(samples):
    return kaldi.fbank(
        torch.from_numpy(samples.copy())[None],
        num_mel_bins=MELS,
        sample_frequency=RATE,
        dither=0.0,
        snip_edges=False,
        window_type="povey",
        high_freq=-400.0,
    ).numpy()


def check_sounds(path, graph, front, tagger, labels, sounds):
    front = session(front.SerializeToString())
    model = sherpa_onnx.OfflineZipformerAudioTaggingModelConfig(model=tagger)
    reference = sherpa_onnx.AudioTagging(
        sherpa_onnx.AudioTaggingConfig(
            model=sherpa_onnx.AudioTaggingModelConfig(zipformer=model), labels=labels, top_k=CLASSES
        )
    )
    worst_feature, worst = 0.0, 0.0
    for samples in cuts(sounds):
        features = front.run(["x"], {"samples": samples[None]})[0][0]
        worst_feature = max(worst_feature, float(np.abs(features - kaldi_reference(samples)).max()))
        stream = reference.create_stream()
        stream.accept_waveform(sample_rate=RATE, waveform=samples)
        expected = np.zeros(CLASSES, np.float32)
        for event in reference.compute(stream):
            expected[event.index] = event.prob
        got = graph.run(None, {"samples": samples[None]})[0]
        if got.shape != (1, CLASSES):
            sys.exit(f"{path} answers {got.shape} where {CLASSES} probabilities are due")
        worst = max(worst, float(np.abs(got[0] - expected).max()))
    found = f"worst feature difference {worst_feature:.4f}, worst probability difference from sherpa-onnx {worst:.4f}"
    if worst_feature > MOST_FEATURE_DIFFERENCE or worst > MOST_PROBABILITY_DIFFERENCE:
        sys.exit(f"{path} differs from the reference: {found}")
    print(f"exported {path}: {found}")


def read(path):
    samples, rate = soundfile.read(path, dtype="float32")
    if rate != RATE or samples.ndim != 1:
        sys.exit(f"{path} is not a mono sound at {RATE} Hz")
    return samples


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--embed", required=True, help="the diarizer's embed.onnx")
    parser.add_argument("--step", required=True, help="the diarizer's step graph")
    parser.add_argument("--tagger", required=True, help="the sound tagger's ONNX file")
    parser.add_argument("--labels", required=True, help="the tagger's class_labels_indices.csv")
    parser.add_argument("--diarizer", required=True, help="the diarizer graph to write")
    parser.add_argument("--sounds", required=True, help="the sound graph to write")
    parser.add_argument("checks", nargs="+", help="sounds to check both graphs with, speech among them")
    args = parser.parse_args()
    sounds = [read(path) for path in args.checks]

    embed, step, tagger = onnx.load(args.embed), onnx.load(args.step), onnx.load(args.tagger)
    front = front_end(NemoFeatures(), ["features"], embed)
    diarizer = chained(front, (embed, [("features", "features")]), (step, [("embeds", "embeds")]))
    tagger_front = front_end(TaggerFeatures(), ["x", "x_lens"], tagger)
    tagging = chained(tagger_front, (tagger, [("x", "x"), ("x_lens", "x_lens")]))

    check_diarizer(args.diarizer, saved(diarizer, args.diarizer), front, args.embed, args.step, sounds)
    check_sounds(args.sounds, saved(tagging, args.sounds), tagger_front, args.tagger, args.labels, sounds)


main()
