"""Original ambient-tech music bed for the Manul promo. Deterministic, no samples.
Usage: python music.py out.wav [duration_s]"""
import sys, wave
import numpy as np

SR = 48000
DUR = float(sys.argv[2]) if len(sys.argv) > 2 else 35.0
BPM = 104.0
BEAT = 60.0 / BPM
N = int(SR * DUR)
t = np.arange(N) / SR
rng = np.random.default_rng(7)

def midi(m): return 440.0 * 2 ** ((m - 69) / 12)

# Am9 - Fmaj7 - Cmaj7 - G6, two bars each
CHORDS = [[57, 60, 64, 67, 71], [53, 57, 60, 64, 69], [48, 55, 59, 64, 67], [55, 59, 62, 64, 71]]
BASS = [45, 41, 36, 43]
BAR = 4 * BEAT
SEG = 2 * BAR

L = np.zeros(N); R = np.zeros(N)

def env_adsr(n, a, r):
    e = np.ones(n)
    na, nr = int(a * SR), int(r * SR)
    e[:na] = np.linspace(0, 1, na) ** 2
    e[-nr:] *= np.linspace(1, 0, nr) ** 2
    return e

def onepole_lp(x, fc):
    a = np.exp(-2 * np.pi * fc / SR)
    y = np.empty_like(x); s = 0.0
    for i in range(len(x)):  # small arrays only
        s = (1 - a) * x[i] + a * s; y[i] = s
    return y

seg_i = 0; start = 0.0
while start < DUR:
    n0 = int(start * SR); n1 = min(N, int((start + SEG + 0.6) * SR))
    n = n1 - n0
    tt = np.arange(n) / SR
    ch = CHORDS[seg_i % 4]
    e = env_adsr(n, 0.9, 1.4)
    for k, m in enumerate(ch):
        f = midi(m)
        for det, pan in ((-0.11, 0.25), (0.13, 0.75)):
            ph = 2 * np.pi * f * (1 + det / 100) * tt + rng.uniform(0, 6.28)
            # soft "warm saw": few harmonics, rolled off
            v = np.sin(ph) + 0.28 * np.sin(2 * ph) + 0.11 * np.sin(3 * ph) + 0.04 * np.sin(4 * ph)
            v *= e * 0.030
            L[n0:n1] += v * (1 - pan); R[n0:n1] += v * pan
    # sub bass, pulsing on each beat
    fb = midi(BASS[seg_i % 4])
    beatpos = (tt % BEAT) / BEAT
    pulse = np.exp(-beatpos * 3.2) * 0.7 + 0.3
    b = np.sin(2 * np.pi * fb * tt) * pulse * e * 0.07
    L[n0:n1] += b; R[n0:n1] += b
    # plucked arpeggio, 8th notes, high register
    notes = ch[1:] + ch[1:][::-1][1:-1]
    step = BEAT / 2
    for j in range(int(SEG / step)):
        ts = j * step
        i0 = int(ts * SR); ln = int(0.5 * SR)
        if i0 + ln > n: break
        f = midi(notes[j % len(notes)] + 12)
        tp = np.arange(ln) / SR
        p = np.sin(2 * np.pi * f * tp) * np.exp(-tp * 7) * 0.016
        pan = 0.3 + 0.4 * ((j % 4) / 3)
        L[n0 + i0:n0 + i0 + ln] += p * (1 - pan); R[n0 + i0:n0 + i0 + ln] += p * pan
    start += SEG; seg_i += 1

# light hat: filtered noise ticks on off-beats, from bar 2
hat = np.zeros(N)
k = 0
tb = BAR * 1
while tb < DUR - 1.5:
    i0 = int((tb + BEAT / 2) * SR); ln = int(0.06 * SR)
    if i0 + ln < N:
        nz = rng.standard_normal(ln)
        nz = nz - np.convolve(nz, np.ones(4) / 4, 'same')  # crude highpass
        hat[i0:i0 + ln] += nz * np.exp(-np.arange(ln) / SR * 70) * 0.010
    tb += BEAT
L += hat * 0.9; R += hat * 1.1

# simple stereo delay/space
d = int(0.31 * SR)
L[d:] += 0.22 * R[:-d]; R[d:] += 0.22 * L[:-d]

# global fades
fade = np.ones(N)
fi, fo = int(1.2 * SR), int(3.0 * SR)
fade[:fi] = np.linspace(0, 1, fi) ** 2
fade[-fo:] = np.linspace(1, 0, fo) ** 2
L *= fade; R *= fade
peak = max(np.abs(L).max(), np.abs(R).max())
L, R = L / peak * 0.5, R / peak * 0.5
out = (np.stack([L, R], 1) * 32767).astype(np.int16)
with wave.open(sys.argv[1], 'wb') as w:
    w.setnchannels(2); w.setsampwidth(2); w.setframerate(SR); w.writeframes(out.tobytes())
print("ok", DUR, "s")
