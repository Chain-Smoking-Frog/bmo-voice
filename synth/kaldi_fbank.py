"""Kaldi's 80-band log-mel fbank of 16 kHz samples (povey window, per-frame DC removal and pre-emphasis) as
convolutions, so that an exported graph holds its own front end."""

import torch
import torch.nn.functional as F
import torchaudio.compliance.kaldi as kaldi

RATE = 16_000
FRAME = 400
HOP = 160
FFT = 512
MELS = 80


class Fbank(torch.nn.Module):
    """Snip-edges frames of `samples` [1, length] to [1, frames, MELS], the bands from 20 Hz to `high_hz` as Kaldi
    reads it: zero or below counts down from Nyquist."""

    def __init__(self, high_hz):
        super().__init__()
        centre = torch.eye(FRAME, dtype=torch.float64) - 1.0 / FRAME
        emphasis = torch.eye(FRAME, dtype=torch.float64)
        emphasis[torch.arange(1, FRAME), torch.arange(FRAME - 1)] = -0.97
        emphasis[0, 0] = 1.0 - 0.97
        window = torch.hann_window(FRAME, periodic=False, dtype=torch.float64) ** 0.85
        angle = (
            2
            * torch.pi
            * torch.outer(torch.arange(FFT // 2 + 1, dtype=torch.float64), torch.arange(FRAME, dtype=torch.float64))
            / FFT
        )
        frame = torch.diag(window) @ emphasis @ centre
        self.register_buffer("cos", (angle.cos() @ frame).float().unsqueeze(1))
        self.register_buffer("sin", (angle.sin() @ frame).float().unsqueeze(1))
        bank, _ = kaldi.get_mel_banks(MELS, FFT, float(RATE), 20.0, high_hz, 100.0, -500.0, 1.0)
        self.register_buffer("bank", F.pad(bank, (0, 1)).float())

    def forward(self, samples):
        x = samples.unsqueeze(1)
        power = F.conv1d(x, self.cos, stride=HOP) ** 2 + F.conv1d(x, self.sin, stride=HOP) ** 2
        logs = torch.clamp(torch.matmul(self.bank, power), min=torch.finfo(torch.float32).eps).log()
        return logs.transpose(1, 2)
