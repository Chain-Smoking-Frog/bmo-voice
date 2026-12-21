"""The pitch movement of a read, widened about its own middle before the voice's timbre is put on it
(docs/voice-plan.md, 「The speech server」)."""

import numpy as np

# The f0 range, in Hz, Applio takes a curve in.
LOWEST_HZ, HIGHEST_HZ = 50.0, 1100.0


def widened(f0: np.ndarray, factor: float) -> np.ndarray:
    """The curve with each voiced frame's distance from the voiced median, in semitones, `factor` times what it was,
    kept within `LOWEST_HZ`..`HIGHEST_HZ`. Unvoiced frames (0) stay, and a factor of 1 changes nothing."""
    voiced = f0 > 0

    if factor == 1 or not voiced.any():
        return f0

    median = np.median(f0[voiced])
    made = f0.copy()
    made[voiced] = np.clip(median * (f0[voiced] / median) ** factor, LOWEST_HZ, HIGHEST_HZ)

    return made
