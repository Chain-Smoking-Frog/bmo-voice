#!/usr/bin/env python
"""The reader: Fish S2-Pro, quantized onto the card, reading lines in a voice's delivery as a stream (docs/voice-plan.md,
「The reader」). It runs in the fish-speech environment as a child of the speech server, which holds the card's lock and
says when the card may be used.

The server writes one JSON object a line on standard input:

- `{do: "load", voice}`: stand on the card for this voice, loading it or coming back to it; answered `ready`;
- `{do: "say", id, text, passage, voice}`: read a line; `passage` names the answer it is a sentence of, or is null;
- `{do: "drop", id}`: leave the line;
- `{do: "park"}`: empty the card, the weights and every line in hand kept in host memory; answered `parked`.

A `voice` is `{folder, reference_words, temperature, top_p, breaths, names?}`. Each answer on standard output is a JSON object a
line: `{did: "ready"}`, `{did: "parked"}`, `{did: "block", id, bytes}` followed by that many bytes of 32-bit float mono
samples at 44.1 kHz, `{did: "end", id}` and `{did: "failed", id, why}`, the id null where the load failed. A closed
standard input ends the process.

usage: <fish-speech>/.venv/bin/python voice-reader.py --fish <dir> --base <dir> --compiled <dir>
"""

import argparse
import json
import os
import queue
import sys
import threading
import time
from dataclasses import dataclass, field
from pathlib import Path

import numpy as np

import reading

# The positions the model is built with: the voice's clip, what is carried, a bundle's words and its sound.
CONTEXT = 4096
SEED = 5310
TOP_K = 30


def journal(said: str) -> None:
    print(f"voice-reader: {said}", file=sys.stderr, flush=True)


def build_model(base: Path, adapter: Path):
    """The two autoregressive models with the adapter folded in, quantized a layer at a time onto the card: the slow
    model's layers to int4 in groups of 32, the fast model's to int8."""
    import torch
    from fish_speech.models.text2semantic.llama import DualARTransformer, precompute_freqs_cis
    # Imported before the meta device is entered: the tokenizer's library cannot be imported inside it.
    from fish_speech.tokenizer import FishTokenizer  # noqa: F401
    from torchao.quantization import Int4WeightOnlyConfig, Int8WeightOnlyConfig, quantize_

    with torch.device("meta"):
        model = DualARTransformer.from_pretrained(str(base), load_weights=True, max_length=CONTEXT)

    config = model.config
    model.freqs_cis = precompute_freqs_cis(config.max_seq_len, config.head_dim, config.rope_base)
    model.causal_mask = torch.tril(torch.ones(config.max_seq_len, config.max_seq_len, dtype=torch.bool))
    model.fast_freqs_cis = precompute_freqs_cis(config.num_codebooks, config.fast_head_dim, config.rope_base)
    left = [name for name, tensor in [*model.named_parameters(), *model.named_buffers()] if tensor.is_meta]

    if left:
        raise RuntimeError(f"the base weights left {len(left)} tensors unloaded, {left[0]} first")

    if adapter.is_file():
        folded = torch.load(adapter, map_location="cpu", weights_only=True)
        scale = float(folded["scale"])

        for name in sorted({key.rsplit(".", 1)[0] for key in folded["state"]}):
            linear = model.get_submodule(name)
            a = folded["state"][f"{name}.lora_A"].float()
            b = folded["state"][f"{name}.lora_B"].float()
            linear.weight.data = (linear.weight.data.float() + scale * (b @ a)).to(linear.weight.dtype)

    model.eval()

    def linear_of(prefix: str):
        return lambda module, name: isinstance(module, torch.nn.Linear) and name.startswith(prefix)

    quantize_(model, Int4WeightOnlyConfig(group_size=32, version=1), filter_fn=linear_of("layers."), device="cuda")
    quantize_(model, Int8WeightOnlyConfig(), filter_fn=linear_of("fast_layers."), device="cuda")

    return model.to(device="cuda")


def build_codec(base: Path, device: str = "cuda", dtype=None):
    """The codec, with each of its transformers' attention mask made at that transformer's own block length rather than
    the 32,768 its code builds them at."""
    import hydra
    import torch
    from hydra import compose, initialize_config_dir
    from hydra.utils import instantiate

    # Imported for the resolvers it registers, and for where the package's configurations stand beside it.
    import fish_speech.models.dac.inference as codec_code

    hydra.core.global_hydra.GlobalHydra.instance().clear()

    with initialize_config_dir(version_base="1.3", config_dir=str(Path(codec_code.__file__).parents[2] / "configs")):
        codec = instantiate(compose(config_name="modded_dac_vq"))

    for module in codec.modules():
        block = getattr(getattr(module, "config", None), "block_size", None)

        if isinstance(block, int) and isinstance(getattr(module, "causal_mask", None), torch.Tensor):
            module.causal_mask = torch.tril(torch.ones(block, block, dtype=torch.bool))

    state = torch.load(base / "codec.pth", map_location="cpu", mmap=True, weights_only=True)
    state = state.get("state_dict", state)

    if any("generator" in key for key in state):
        state = {key.replace("generator.", ""): value for key, value in state.items() if "generator." in key}

    codec.load_state_dict(state, strict=False, assign=True)

    return codec.eval().to(dtype=torch.bfloat16 if dtype is None else dtype).to(device)


def decoded(codec, codes, made: int):
    """The sound of the frames of `codes` from `made` on: the whole bundle's codes dequantized, since the quantizer
    reads across them, and only the new frames decoded, on `LEFT_FRAMES` before them."""
    latents = codec.quantizer.decode(codes[None])
    per = latents.shape[-1] // codes.shape[1]
    low = max(0, made - reading.LEFT_FRAMES)

    return codec.decoder(latents[..., low * per:]).squeeze()[(made - low) * reading.HOP:]


def leaves(tensor):
    """The tensors that own memory under `tensor`: itself, or the inner ones of a quantized wrapper."""
    from torch.utils._python_dispatch import is_traceable_wrapper_subclass

    if not is_traceable_wrapper_subclass(tensor):
        yield tensor

        return

    for name in tensor.__tensor_flatten__()[0]:
        yield from leaves(getattr(tensor, name))


def card_storages(modules) -> list:
    """Every card storage the modules hold, each once."""
    import torch

    found = {}

    for root in modules:
        for module in root.modules():
            held = [*module._parameters.values(), *module._buffers.values(),
                    *(value for value in vars(module).values() if isinstance(value, torch.Tensor))]

            for tensor in held:
                for leaf in () if tensor is None else leaves(tensor):
                    if leaf.is_cuda:
                        storage = leaf.untyped_storage()

                        if storage.nbytes():
                            found[storage.data_ptr()] = storage

    return list(found.values())


class FrameStep:
    """The step that makes one frame once the prompt is read: the slow model's token and the fast model's codebooks,
    sampled as fish-speech's own decode step samples them, compiled by inductor at its fixed shapes and replayed as one
    CUDA graph. Its attention reads the whole context, masked to what has been written. The graph reads the weights
    and caches at the addresses they had when it was captured, so it is let go (`forget`) before they move and captured
    again by the next frame; the compiled kernels outlive every graph. A step that fails to compile is taken uncompiled
    from then on."""

    def __init__(self) -> None:
        import torch
        import torch._inductor.config
        from fish_speech.models.text2semantic.inference import decode_one_token_ar

        # Random numbers drawn by the same calls as uncompiled.
        torch._inductor.config.fallback_random = True

        def frame(model, x, input_pos, temperature, top_p, top_k, semantic_logit_bias, previous_tokens):
            return decode_one_token_ar(model, x, input_pos, temperature, top_p, top_k, semantic_logit_bias, None, None,
                                       previous_tokens=previous_tokens)

        self.plain = frame
        self.compiled = torch.compile(frame, mode="default", fullgraph=True, dynamic=False)
        self.broken = False
        # How long the last capture took, in seconds: one that compiled is told by it.
        self.captured_s = 0.0
        self.forget()

    def forget(self) -> None:
        self.graph = None
        self.inputs: list | None = None
        self.sampling: tuple | None = None
        self.out = None

    def __call__(self, model, x, input_pos, temperature, top_p, semantic_logit_bias, previous_tokens):
        import torch
        from torch.nn.attention import SDPBackend, sdpa_kernel

        with sdpa_kernel(SDPBackend.MATH):
            if not self.broken and self.graph is None:
                try:
                    self.capture(model, x, input_pos, temperature, top_p, semantic_logit_bias, previous_tokens)
                except torch.cuda.OutOfMemoryError:
                    self.forget()
                    raise
                except Exception as failure:
                    journal(f"the frame step could not be compiled, so it runs uncompiled: {type(failure).__name__}: {failure}")
                    self.broken = True
                    self.forget()

            if self.broken:
                return self.plain(model, x, input_pos, temperature, top_p, TOP_K, semantic_logit_bias, previous_tokens)

        frame_x, frame_pos, frame_previous, *sampled = self.inputs
        frame_x.copy_(x)
        frame_pos.copy_(input_pos)
        frame_previous.copy_(previous_tokens)

        # The sampling's tensors stand the same for every frame of a line, so they are copied in only where others are
        # handed in.
        if any(held is not given for held, given in zip(self.sampling, (temperature, top_p, semantic_logit_bias))):
            for into, given in zip(sampled, (temperature, top_p, semantic_logit_bias)):
                into.copy_(given)

            self.sampling = (temperature, top_p, semantic_logit_bias)

        self.graph.replay()

        return self.out

    def capture(self, model, x, input_pos, temperature, top_p, semantic_logit_bias, previous_tokens) -> None:
        """The compiled frame run twice on a side stream, as a capture asks, then captured on copies of the inputs; the
        generator's state is put back after."""
        import torch

        started = time.monotonic()
        inputs = [tensor.clone() for tensor in (x, input_pos, previous_tokens, temperature, top_p, semantic_logit_bias)]
        frame_x, frame_pos, frame_previous, frame_temperature, frame_top_p, frame_bias = inputs
        arguments = (model, frame_x, frame_pos, frame_temperature, frame_top_p, TOP_K, frame_bias, frame_previous)
        drawn = torch.cuda.get_rng_state()
        side = torch.cuda.Stream()
        side.wait_stream(torch.cuda.current_stream())

        with torch.cuda.stream(side):
            for _ in range(2):
                self.compiled(*arguments)

        torch.cuda.current_stream().wait_stream(side)
        graph = torch.cuda.CUDAGraph()

        with torch.cuda.graph(graph):
            out = self.compiled(*arguments)

        torch.cuda.set_rng_state(drawn)
        torch.cuda.synchronize()
        self.graph, self.inputs, self.out = graph, inputs, out
        self.sampling = (temperature, top_p, semantic_logit_bias)
        self.captured_s = time.monotonic() - started


@dataclass
class Turn:
    """One bundle as it was read: its sentences as the model was given them, its codes and each frame's loudness."""

    said: list[str]
    codes: object
    levels: np.ndarray


@dataclass
class Strand:
    """A conversation the model carries on: its turns, the tokens of what the cache was last written with, how many
    positions of the cache hold them, the characters said since its last breath, and the cache past the clip kept in
    host memory while another strand has the card's."""

    turns: list = field(default_factory=list)
    tokens: np.ndarray | None = None
    fed: int = 0
    since_breath: int = 0
    saved: list | None = None


@dataclass
class Line:
    """A line in hand: what is left of it, its strand, and where the bundle being read stands."""

    id: int
    voice: dict
    bundles: list
    standing: reading.Standing
    strand: Strand
    opening: reading.Opening = field(default_factory=reading.Opening)
    at: int = 0
    # Set while a bundle is being read.
    said: list | None = None
    prompt: np.ndarray | None = None
    cur: object = None
    position: object = None
    previous: object = None
    random: object = None
    codes: list = field(default_factory=list)
    levels: list = field(default_factory=list)
    made: int = 0
    most: int = 0
    sampling: tuple | None = None


class Mouth:
    """The model and the codec for one voice, on the card or parked in host memory, and the reading of lines."""

    def __init__(self, base: Path) -> None:
        self.base = base
        self.model = None
        self.codec = None
        self.step = None
        self.key = None
        self.parked: list | None = None
        self.lines_parked: list = []
        # The strand whose rows the card's cache holds past the clip's.
        self.owner: Strand | None = None

    @staticmethod
    def key_of(voice: dict) -> tuple:
        folder = Path(voice["folder"])
        files = [folder / "lora.pt", folder / "reference.wav"]

        return (str(folder), voice["reference_words"], *(path.stat().st_mtime_ns if path.is_file() else 0 for path in files))

    def stand(self, voice: dict) -> None:
        """The voice on the card, ready to read: parked weights put back where they are this voice's, and else loaded."""
        key = self.key_of(voice)

        if self.key == key and self.parked is None:
            return

        if self.key == key:
            self.unpark()
        else:
            self.release()
            self.load(voice)
            self.key = key

        self.warm(voice)

    def load(self, voice: dict) -> None:
        import torch
        import torchaudio
        import soundfile as sf

        folder = Path(voice["folder"])
        self.model = build_model(self.base, folder / "lora.pt")
        self.codec = build_codec(self.base)

        audio, rate = sf.read(folder / "reference.wav", dtype="float32", always_2d=True)
        mono = torchaudio.functional.resample(torch.from_numpy(audio.mean(axis=1))[None], rate, self.codec.sample_rate)

        with torch.inference_mode():
            heard = mono[None].to(device="cuda", dtype=torch.bfloat16)
            codes, _ = self.codec.encode(heard, torch.tensor([heard.shape[2]], device="cuda", dtype=torch.long))

        self.reference = (voice["reference_words"], (codes[0] if codes.ndim == 3 else codes).cpu())

        with torch.device("cuda"):
            self.model.setup_caches(max_batch_size=1, max_seq_len=self.model.config.max_seq_len, dtype=torch.bfloat16)

        self.model._cache_setup_done = True
        config = self.model.config
        self.end = self.model.tokenizer.get_token_id("<|im_end|>")
        self.rows = config.num_codebooks + 1
        self.bias = torch.full((1, 1, config.vocab_size), float("-inf"), device="cuda", dtype=torch.bfloat16)
        self.bias[0, 0, config.semantic_begin_id:config.semantic_end_id + 1] = 0
        self.bias[0, 0, self.end] = 0

        if self.step is None:
            self.step = FrameStep()

        # The clip's part of the cache, read once for every line.
        clip = self.encoded([], None)
        self.clip = clip.shape[1]

        with torch.inference_mode():
            self.random_from(SEED)
            self.fill(clip, 0, *self.sampling_of(voice))

    def warm(self, voice: dict) -> None:
        """A short line read and thrown away, so the step is compiled and captured before the reader says it is ready."""
        line = self.line(0, voice, "Ready.", Strand(), None)

        for _ in range(2):
            self.block(line)

        self.owner = None
        journal(f"the frame step was captured in {self.step.captured_s:.1f} s")

    def park(self, lines: list) -> None:
        """Everything off the card: the graph let go, each storage copied to host memory and emptied in place, so every
        tensor stays the object the compiled step knows."""
        import torch

        if self.model is None or self.parked is not None:
            return

        self.step.forget()
        torch.cuda.synchronize()

        for line in lines:
            if line.said is not None:
                line.cur, line.position, line.previous = line.cur.cpu(), line.position.cpu(), line.previous.cpu()

        self.bias = self.bias.cpu()
        self.parked = []

        for storage in card_storages([self.model, self.codec]):
            self.parked.append((storage, storage.cpu(), storage.nbytes()))
            storage.resize_(0)

        torch.cuda.empty_cache()
        journal(f"parked; {torch.cuda.memory_allocated() >> 20} MiB left allocated on the card, "
                f"{torch.cuda.memory_reserved() >> 20} MiB reserved")
        self.lines_parked = list(lines)

    def unpark(self) -> None:
        for storage, held, size in self.parked:
            storage.resize_(size)
            storage.copy_(held)

        self.parked = None
        self.bias = self.bias.cuda()

        for line in self.lines_parked:
            if line.said is not None:
                line.cur, line.position, line.previous = line.cur.cuda(), line.position.cuda(), line.previous.cuda()

        self.lines_parked = []

    def release(self) -> None:
        import gc

        import torch

        if self.step is not None:
            self.step.forget()

        self.model = self.codec = self.parked = self.owner = self.key = None
        self.lines_parked = []
        gc.collect()

        if torch.cuda.is_available():
            torch.cuda.empty_cache()

    def encoded(self, turns: list, text: str | None) -> np.ndarray:
        """The conversation's tokens: the voice's clip, the turns carried and, where `text` is given, that turn's words
        with the sound still to come."""
        from fish_speech.models.text2semantic import inference

        words, clip = self.reference
        conversation = inference.Conversation()

        def add(role: str, parts: list, **more) -> None:
            conversation.append(inference.Message(role=role, parts=parts, cal_loss=False,
                                                  **({"add_im_start": True, "add_im_end": True} | more)))

        def words_part(said: str):
            return inference.TextPart(text=said, cal_loss=False)

        add("system", [words_part("convert the provided text to speech reference to the following:\n\nText:\n"),
                       words_part(f"<|speaker:0|>{words}"), words_part("\n\nSpeech:\n"),
                       inference.VQPart(codes=clip, cal_loss=False)])

        for turn in turns:
            add("user", [words_part(" ".join(turn.said))])
            add("assistant", [inference.VQPart(codes=turn.codes, cal_loss=False)], modality="voice")

        if text is not None:
            add("user", [words_part(text)])
            add("assistant", [], modality="voice", add_im_end=False)

        return conversation.encode_for_inference(self.model.tokenizer, num_codebooks=self.model.config.num_codebooks)[0].numpy()

    def sampling_of(self, voice: dict) -> tuple:
        import torch

        return tuple(torch.tensor(voice[name], device="cuda", dtype=torch.bfloat16) for name in ("temperature", "top_p"))

    def random_from(self, seed: int) -> None:
        import torch

        torch.manual_seed(seed)

    def fill(self, tokens: np.ndarray, start: int, temperature, top_p):
        """The positions of `tokens` from `start` on written into the cache; answers the frame sampled after them."""
        import torch
        from fish_speech.models.text2semantic.inference import decode_one_token_ar

        asked = torch.from_numpy(tokens[:, start:]).cuda().reshape(1, tokens.shape[0], -1)
        end = tokens.shape[1]

        return decode_one_token_ar(self.model, asked, torch.arange(start, end, device="cuda"), temperature, top_p, TOP_K,
                                   self.bias, None, None, kv_len=end).clone().view(1, self.rows, 1)

    def caches(self) -> list:
        return [layer.attention.kv_cache for layer in self.model.layers]

    def take(self, strand: Strand) -> None:
        """The card's cache made this strand's, the one that had it put away in host memory."""
        if self.owner is strand:
            return

        if self.owner is not None:
            self.owner.saved = [(cache.k_cache[:, :, self.clip:self.owner.fed].to("cpu"),
                                 cache.v_cache[:, :, self.clip:self.owner.fed].to("cpu")) for cache in self.caches()]

        if strand.saved is not None:
            for cache, (keys, values) in zip(self.caches(), strand.saved):
                cache.k_cache[:, :, self.clip:strand.fed] = keys.cuda()
                cache.v_cache[:, :, self.clip:strand.fed] = values.cuda()

            strand.saved = None

        self.owner = strand

    def line(self, id: int, voice: dict, text: str, strand: Strand, answer: str | None) -> Line:
        return Line(id, voice, reading.bundles(text, voice.get("names", [])), reading.Standing(answer), strand)

    def carried(self, strand: Strand, within_line: bool, text: str) -> list:
        """The turns the next bundle carries on from: every one for a new sentence of an answer where they and it fit
        the context, and else the last about 10 s of the latest."""
        if not strand.turns:
            return []

        if not within_line:
            spoken = self.encoded(strand.turns, text).shape[1] + reading.likely_frames(text)

            if spoken <= CONTEXT:
                return strand.turns

        last = strand.turns[-1]
        said, start = reading.carried(last.said, last.levels)
        turns = [Turn(said, last.codes[:, start:], last.levels[start:])]

        return turns if self.encoded(turns, text).shape[1] + reading.likely_frames(text) <= CONTEXT else []

    def open(self, line: Line) -> None:
        """The line's next bundle put to the model: what differs from the cache is written, and its first frame
        sampled."""
        import torch

        sentences = line.bundles[line.at]
        strand = line.strand

        if line.voice["breaths"]:
            sentences, strand.since_breath = reading.breathed(sentences, strand.since_breath)

        text = " ".join(sentences)

        # A further sentence of an answer keeps the pause it starts with, and goes out as it is made.
        if line.at == 0 and strand.turns:
            line.opening.open = True

        strand.turns = self.carried(strand, line.at > 0, text)
        tokens = self.encoded(strand.turns, text)

        if tokens.shape[1] >= CONTEXT:
            raise ValueError("the line's words do not fit the context")

        self.take(strand)
        shared = 0 if strand.tokens is None else min(reading.first_difference(strand.tokens, tokens), strand.fed)
        start = max(self.clip, min(shared, tokens.shape[1] - 1))
        line.sampling = self.sampling_of(line.voice)

        if line.random is None:
            self.random_from(SEED)
        else:
            torch.cuda.set_rng_state(line.random)

        line.cur = self.fill(tokens, start, *line.sampling)
        line.position = torch.tensor([tokens.shape[1]], device="cuda", dtype=torch.int)
        line.previous = torch.zeros((self.rows, self.ras()), dtype=torch.int, device="cuda")
        line.random = torch.cuda.get_rng_state()
        line.said, line.prompt = sentences, tokens
        line.codes, line.levels, line.made, line.most = [line.cur[0, 1:].clone()], [], 0, reading.most_frames(text)
        strand.fed = tokens.shape[1]
        strand.tokens = np.concatenate((tokens, line.cur[0].cpu().numpy()), axis=1)

    @staticmethod
    def ras() -> int:
        from fish_speech.models.text2semantic import inference

        return inference.RAS_WIN_SIZE

    def block(self, line: Line) -> tuple[np.ndarray, bool]:
        """One block of the line: the sound made, empty while its opening is held, and whether the line has ended."""
        import torch

        with torch.inference_mode():
            if line.said is None:
                if line.at >= len(line.bundles):
                    return line.opening.rest(), True

                self.open(line)
            else:
                self.take(line.strand)
                torch.cuda.set_rng_state(line.random)

            strand = line.strand
            ended = int(line.cur[0, 0, 0]) == self.end
            frames = []

            if ended:
                line.codes = []

            while not ended and len(frames) < reading.BLOCK_FRAMES:
                if strand.fed >= CONTEXT - 1 or len(line.codes) >= line.most:
                    journal("a reading ran to its end without closing its turn, so it is ended")
                    ended = True

                    break

                made = self.step(self.model, line.cur, line.position, *line.sampling, self.bias, line.previous)
                line.cur = made.clone().view(1, self.rows, 1)
                strand.fed += 1
                line.position += 1
                line.previous = line.previous.roll(-1, 1)
                line.previous[:, -1] = line.cur[0, :, 0]

                if int(line.cur[0, 0, 0]) == self.end:
                    ended = True
                else:
                    line.codes.append(line.cur[0, 1:].clone())
                    frames.append(line.cur[0].clone())

            line.random = torch.cuda.get_rng_state()

            if frames:
                strand.tokens = np.concatenate((strand.tokens, torch.cat(frames, 1).cpu().numpy()), axis=1)

            sound = np.zeros(0, dtype=np.float32)

            if len(line.codes) > line.made:
                codes = torch.cat(line.codes, 1)
                sound = decoded(self.codec, codes, line.made).float().cpu().numpy()
                line.levels.extend(np.sqrt(np.mean(sound.reshape(-1, reading.HOP) ** 2, axis=1)))
                line.made = codes.shape[1]

            if ended:
                if line.made:
                    strand.turns = [*strand.turns,
                                    Turn(line.said, torch.cat(line.codes, 1).cpu(), np.array(line.levels))]

                line.said = None
                line.at += 1

        out = line.opening.take(sound)
        done = ended and line.at >= len(line.bundles)

        return (np.concatenate((out, line.opening.rest())), True) if done else (out, False)


class Reader:
    """The commands taken in turn with the reading: a command is answered between two blocks."""

    def __init__(self, mouth: Mouth, out) -> None:
        self.mouth = mouth
        self.out = out
        self.commands: queue.Queue = queue.Queue()
        self.lines: list[Line] = []
        self.answers = reading.Answers()
        self.standing = False

    def say_back(self, message: dict, sound: bytes = b"") -> None:
        self.out.write(json.dumps(message).encode() + b"\n" + sound)
        self.out.flush()

    def listen(self) -> None:
        for said in sys.stdin.buffer:
            self.commands.put(json.loads(said))

        # The server is gone, and with it the card's lock: the card is left at once.
        os._exit(0)

    def run(self) -> None:
        threading.Thread(target=self.listen, daemon=True, name="commands").start()

        while True:
            while not (self.standing and self.lines) or not self.commands.empty():
                self.obey(self.commands.get())

            self.read_one()

    def obey(self, command: dict) -> None:
        match command["do"]:
            case "load":
                try:
                    self.stand(command["voice"])
                except Exception as failure:
                    journal(f"the reader could not stand up: {type(failure).__name__}: {failure}")
                    self.say_back({"did": "failed", "id": None, "why": str(failure)[:300]})
                    os._exit(1)

                self.standing = True
                self.say_back({"did": "ready"})
            case "park":
                self.mouth.park(self.lines)
                self.standing = False
                self.say_back({"did": "parked"})
            case "say":
                voice, name = command["voice"], command.get("passage")
                strand = Strand() if name is None else self.answers.of(name, Strand)
                line = self.mouth.line(command["id"], voice, command["text"], strand, name)
                self.lines.append(line)
            case "drop":
                self.lines = [line for line in self.lines if line.id != command["id"]]
            case other:
                raise ValueError(f"no command {other}")

    def stand(self, voice: dict) -> None:
        if self.mouth.key is not None and self.mouth.key != self.mouth.key_of(voice):
            self.forget()

        self.mouth.stand(voice)

    def forget(self) -> None:
        """What was carried is of another voice. A line that has sounded cannot go on in it and fails; the rest start
        afresh."""
        self.answers.clear()

        for line in list(self.lines):
            if line.standing.first_at is None:
                line.strand, line.said, line.at, line.random = Strand(), None, 0, None
                line.opening = reading.Opening()
            else:
                self.fail(line, "the voice changed")

    def fail(self, line: Line, why: str) -> None:
        self.lines.remove(line)

        if self.mouth.owner is line.strand:
            self.mouth.owner = None

        line.strand.tokens, line.strand.fed, line.strand.turns, line.strand.saved = None, 0, [], None
        self.say_back({"did": "failed", "id": line.id, "why": why[:300]})

    def read_one(self) -> None:
        # A line in another voice waits for those in the one that stands.
        ready = [line for line in self.lines if self.mouth.key_of(line.voice) == self.mouth.key] or self.lines
        at = reading.whose_turn([line.standing for line in ready], time.monotonic())

        if at is None:
            return

        line = ready[at]

        try:
            if self.mouth.key != self.mouth.key_of(line.voice):
                self.stand(line.voice)

            sound, done = self.mouth.block(line)
        except Exception as failure:
            journal(f"a line could not be read: {type(failure).__name__}: {failure}")

            # A change of voice may already have failed it.
            if line in self.lines:
                self.fail(line, str(failure))

            return

        if sound.size:
            standing = line.standing

            if standing.first_at is None:
                standing.first_at = time.monotonic()

            standing.made_s += len(sound) / reading.RATE
            raw = sound.astype("<f4").tobytes()
            self.say_back({"did": "block", "id": line.id, "bytes": len(raw)}, raw)

        if done:
            self.lines.remove(line)
            self.say_back({"did": "end", "id": line.id})


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--fish", required=True)
    parser.add_argument("--base", required=True)
    parser.add_argument("--compiled", required=True)
    args = parser.parse_args()

    # Both are read as torch is imported and first touches the card.
    os.environ["TORCHINDUCTOR_CACHE_DIR"] = str(Path(args.compiled).resolve())
    os.environ.setdefault("PYTORCH_CUDA_ALLOC_CONF", "expandable_segments:True")
    sys.path.insert(0, str(Path(args.fish).resolve()))

    # Libraries print to standard output, which is the answers' alone: theirs goes to the journal.
    out = os.fdopen(os.dup(1), "wb")
    os.dup2(2, 1)

    Reader(Mouth(Path(args.base).resolve()), out).run()


if __name__ == "__main__":
    main()
