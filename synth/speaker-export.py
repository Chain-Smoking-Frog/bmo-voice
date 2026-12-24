"""Exports the CAM++ speaker model (3D-Speaker, 200k-speaker Mandarin checkpoint) to one ONNX graph that takes 16 kHz
samples and answers the speaker embedding, its Kaldi fbank front end included, and checks the graph against the
maker's pipeline.

Run with torch, torchaudio, onnx and onnxruntime:
  python3 synth/speaker-export.py --source <3D-Speaker checkout> --checkpoint campplus_cn_common.bin --output speaker-model.onnx
"""

import argparse
import sys

import numpy as np
import onnxruntime
import torch
import torchaudio.compliance.kaldi as kaldi

from kaldi_fbank import MELS, RATE, Fbank

EMBEDDING = 192
MIN_COSINE = 0.999


class Speaker(torch.nn.Module):
    """CAM++ behind the front end 3D-Speaker feeds it: Kaldi's fbank with its time mean taken off."""

    def __init__(self, body):
        super().__init__()
        self.front, self.body = Fbank(0.0), body

    def forward(self, samples):
        features = self.front(samples)
        return self.body(features - features.mean(dim=1, keepdim=True))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--source", required=True, help="a 3D-Speaker checkout")
    parser.add_argument("--checkpoint", required=True, help="the CAM++ checkpoint file")
    parser.add_argument("--output", required=True, help="the ONNX file to write")
    args = parser.parse_args()

    sys.path.insert(0, args.source)
    from speakerlab.models.campplus.DTDNN import CAMPPlus

    body = CAMPPlus(feat_dim=MELS, embedding_size=EMBEDDING)
    body.load_state_dict(torch.load(args.checkpoint, map_location="cpu", weights_only=True))
    body.eval()
    model = Speaker(body).eval()

    with torch.no_grad():
        torch.onnx.export(
            model,
            (torch.randn(1, 3 * RATE) * 0.1,),
            args.output,
            input_names=["samples"],
            output_names=["embedding"],
            dynamic_axes={"samples": {1: "length"}},
            opset_version=17,
            dynamo=False,
        )

    session = onnxruntime.InferenceSession(args.output, providers=["CPUExecutionProvider"])
    generator = np.random.default_rng(5244)
    worst = 1.0

    for length in (RATE // 2, RATE, 3 * RATE // 2, 2 * RATE, 3 * RATE, 7 * RATE + 777, 17 * RATE):
        steps = np.arange(length) / RATE
        voiced = sum(np.sin(2 * np.pi * 140 * k * steps) / k for k in range(1, 12))
        samples = (0.2 * voiced * (1 + 0.5 * np.sin(2 * np.pi * 3 * steps)) + 0.01 * generator.standard_normal(length))
        samples = samples.astype("float32")
        with torch.no_grad():
            features = kaldi.fbank(torch.from_numpy(samples)[None], num_mel_bins=MELS, sample_frequency=RATE, dither=0.0)
            expected = body((features - features.mean(0, keepdim=True)).unsqueeze(0)).numpy().ravel()

        got = session.run(None, {"samples": samples[None]})[0].ravel()
        cosine = float(expected @ got / np.linalg.norm(expected) / np.linalg.norm(got))
        worst = min(worst, cosine)

    if worst < MIN_COSINE:
        sys.exit(f"the exported graph differs from the maker's pipeline: worst cosine {worst:.6f}")

    print(f"exported {args.output}: worst cosine against the maker's pipeline {worst:.6f}")


main()
