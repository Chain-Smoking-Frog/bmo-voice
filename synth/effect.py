"""A voice's speaker effect laid on the speech of a line as it streams: ffmpeg filters the line, and the filtered sound
is blended over the original where the voice is heard, so breaths and small sounds stay as they were read
(docs/voice-plan.md, 「A reading voice」)."""

import subprocess
import threading

import numpy as np
from scipy.signal import butter, sosfilt

# A voice shows in this band; breath and hiss sit mostly above it.
SPEECH_BAND_HZ = (100, 1000)
# The steps the speech level is judged in, and how many of the latest ones it is averaged over.
HOP_S = 0.005
LEVEL_HOPS = 3
# ffmpeg keeps back a packet of its input until the next one comes: a block is waited for up to this much short.
KEPT_SAMPLES = 2048
ANSWER_WAIT_S = 0.5


class Speaker:
    """One line through the effect. `feed` takes the next samples and answers the blended ones ready so far; `finish`
    answers the rest, as many samples in all as were fed. `filter` is an ffmpeg filter graph of one input and output,
    `delay_ms` how far its output lags, `gain_db` what brings it to the original's level, `low_db` and `high_db` the
    speech level under which the original stands and over which the effect does, and `hold_ms` how long the effect is
    held to each side of speech, which is also how far the judging looks ahead."""

    def __init__(self, rate: int, filter: str, delay_ms: float, gain_db: float, low_db: float, high_db: float,
                 hold_ms: float) -> None:
        self.hop = round(rate * HOP_S)
        self.delay = round(rate * delay_ms / 1000)
        self.gain = 10 ** (gain_db / 20)
        self.low, self.high = low_db, high_db
        self.hold = round(hold_ms / 1000 / HOP_S)
        self.fade = max(1, self.hold // 2)
        self.sos = butter(4, SPEECH_BAND_HZ, "band", fs=rate, output="sos")
        self.state = np.zeros((len(self.sos), 2))
        # The samples not yet blended, and those of them not yet a whole hop for the judging.
        self.dry = np.zeros(0, dtype=np.float32)
        self.unjudged = np.zeros(0, dtype=np.float32)
        self.power: list[float] = []
        self.speech: list[float] = []
        self.held: list[float] = []
        self.mixed = 0.0
        self.blended = 0
        self.written = 0
        self.wet = bytearray()
        self.skip = self.delay * 4
        self.ended = False
        self.came = threading.Condition()
        self.ffmpeg = subprocess.Popen(
            ["ffmpeg", "-v", "error", "-nostdin", "-probesize", "32", "-analyzeduration", "0",
             "-f", "f32le", "-ar", str(rate), "-ac", "1", "-i", "pipe:0", "-af", filter,
             "-f", "f32le", "-ar", str(rate), "-ac", "1", "-flush_packets", "1", "pipe:1"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0,
        )
        self.listener = threading.Thread(target=self._listen, daemon=True, name="effect")
        self.listener.start()

    def _listen(self) -> None:
        while sound := self.ffmpeg.stdout.read(1 << 16):
            with self.came:
                skipped = min(self.skip, len(sound))
                self.skip -= skipped
                self.wet += sound[skipped:]
                self.came.notify_all()

        with self.came:
            self.ended = True
            self.came.notify_all()

    def feed(self, samples: np.ndarray) -> np.ndarray:
        samples = np.asarray(samples, dtype=np.float32)
        self.ffmpeg.stdin.write(samples.tobytes())
        self.written += len(samples)
        self._judge(samples)
        self.dry = np.concatenate((self.dry, samples))
        expected = (self.written - self.delay - KEPT_SAMPLES) * 4

        with self.came:
            self.came.wait_for(lambda: self.ended or self.blended * 4 + len(self.wet) >= expected, ANSWER_WAIT_S)

        return self._blend(last=False)

    def finish(self) -> np.ndarray:
        # Silence behind the line pushes its end out of the filter.
        self.ffmpeg.stdin.write(np.zeros(self.delay + KEPT_SAMPLES * 4, dtype=np.float32).tobytes())
        self.ffmpeg.stdin.close()
        self.listener.join()

        if self.ffmpeg.wait() != 0:
            raise OSError("ffmpeg could not run the voice's effect")

        self._judge(np.zeros((self.hold + 1) * self.hop, dtype=np.float32))

        return self._blend(last=True)

    def close(self) -> None:
        if self.ffmpeg.poll() is None:
            self.ffmpeg.kill()

        self.listener.join()
        self.ffmpeg.wait()

        for pipe in (self.ffmpeg.stdin, self.ffmpeg.stdout):
            pipe.close()

    def _judge(self, samples: np.ndarray) -> None:
        """How much of each whole hop is speech, 0 to 1."""
        self.unjudged = np.concatenate((self.unjudged, samples))
        whole = len(self.unjudged) // self.hop * self.hop
        band, self.state = sosfilt(self.sos, self.unjudged[:whole], zi=self.state)
        self.unjudged = self.unjudged[whole:]

        for power in (band.reshape(-1, self.hop) ** 2).mean(axis=1):
            self.power.append(power)
            level = 10 * np.log10(np.mean(self.power[-LEVEL_HOPS:]) + 1e-14)
            self.speech.append(float(np.clip((level - self.low) / (self.high - self.low), 0, 1)))

    def _blend(self, last: bool) -> np.ndarray:
        """Every hop whose look-ahead is judged and whose filtered sound has come, blended; all that is left where
        `last`."""
        out = []

        with self.came:
            wet = np.frombuffer(bytes(self.wet), dtype=np.float32)

        used = 0

        while len(self.dry):
            at = len(self.held)
            size = min(self.hop, len(self.dry))

            if not last and (len(self.dry) < self.hop or len(self.speech) <= at + self.hold
                             or len(wet) - used < self.hop):
                break

            self.held.append(max(self.speech[max(0, at - self.hold):at + self.hold + 1], default=0.0))
            target = sum(self.held[-self.fade:]) / self.fade
            mix = np.linspace(self.mixed, target, self.hop, endpoint=False, dtype=np.float32)[:size]
            self.mixed = target
            dry, filtered = self.dry[:size], wet[used:used + size]
            filtered = np.pad(filtered, (0, size - len(filtered)))
            out.append(dry + mix * (filtered * np.float32(self.gain) - dry))
            self.dry = self.dry[size:]
            used += size

        with self.came:
            del self.wet[:used * 4]
            self.blended += used

        return np.concatenate(out) if out else np.zeros(0, dtype=np.float32)
