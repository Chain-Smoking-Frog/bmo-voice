"""The level a spoken piece is brought to: one loudness for every piece, under a peak ceiling
(docs/voice-plan.md, 「What the sound carries」)."""

import numpy as np
import pyloudnorm
from scipy.ndimage import minimum_filter1d, uniform_filter1d

# The integrated loudness (ITU-R BS.1770) every piece is brought to.
TARGET_LUFS = -16.0
# The sample peak no piece passes, -2 dBFS: the room left is what Opus encoding adds to a peak.
CEILING = 10 ** (-2 / 20)
# The most a piece is raised by, so a near-silent one is not blown up into its noise.
MOST_GAIN_DB = 24.0
# A sound measured under this carries nothing to set a level by (BS.1770's absolute gate).
GATE_LUFS = -70.0
# How far ahead of and behind a peak the limiter turns the sound down.
LOOKAHEAD_S = 0.005
# The limiter takes loudness off a sound with tall peaks, which is made up in this many further rounds at most.
MAKEUP_ROUNDS = 4


def levelled(audio: np.ndarray, rate: int) -> np.ndarray:
    """Mono `audio` at `TARGET_LUFS` with no sample past `CEILING`, as far as `MOST_GAIN_DB` reaches."""
    if not audio.size:
        return audio

    # A piece shorter than the gating block is measured whole: the meter refuses a sound shorter than its block.
    meter = pyloudnorm.Meter(rate, block_size=min(0.4, (audio.size - 0.5) / rate))
    measured = meter.integrated_loudness(audio)

    if not measured >= GATE_LUFS:
        return _limited(audio, rate)

    gain_db = min(TARGET_LUFS - measured, MOST_GAIN_DB)
    made = _limited(audio * 10 ** (gain_db / 20), rate)

    for _ in range(MAKEUP_ROUNDS):
        short = TARGET_LUFS - meter.integrated_loudness(made)

        if short <= 0.1 or gain_db >= MOST_GAIN_DB:
            break

        gain_db = min(gain_db + short, MOST_GAIN_DB)
        made = _limited(audio * 10 ** (gain_db / 20), rate)

    return made


def _limited(audio: np.ndarray, rate: int) -> np.ndarray:
    """A look-ahead peak limiter: the gain each sample needs, held over twice the window it is then smoothed over,
    so the smoothed gain is nowhere more than a sample needs."""
    window = int(rate * LOOKAHEAD_S) | 1
    needed = CEILING / np.maximum(np.abs(audio), CEILING)
    gain = uniform_filter1d(minimum_filter1d(needed, 2 * window + 1), window)

    return np.clip(audio * gain, -CEILING, CEILING).astype(np.float32)
