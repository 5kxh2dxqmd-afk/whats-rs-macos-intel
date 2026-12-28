"""Generate and verify whats-rs's original notification WAVs (root MIT License)."""

import argparse
from array import array
from io import BytesIO
from pathlib import Path
import wave

SAMPLE_RATE = 24_000
FRAMES_PER_MS = SAMPLE_RATE // 1_000


def pop(duration_ms, seed, filter_shift, peak):
    """Make a single pop from fixed-seed, band-limited noise."""
    frames = duration_ms * FRAMES_PER_MS
    attack = 3 * FRAMES_PER_MS
    fast = slow = 0
    samples = []
    for index in range(frames):
        seed = (1_664_525 * seed + 1_013_904_223) & 0xFFFFFFFF
        noise = (seed >> 16) - 32_768
        fast += (noise - fast) >> filter_shift
        slow += (noise - slow) >> (filter_shift + 3)

        # Ramp in briefly and use a squared decay to land exactly at silence.
        ramp = min(index, attack)
        remaining = frames - 1 - index
        samples.append((fast - slow) * ramp * remaining**2)

    loudest = max(map(abs, samples))
    return [sample * peak // loudest for sample in samples]


def encode(samples):
    output = BytesIO()
    with wave.open(output, "wb") as wav:
        wav.setparams((1, 2, SAMPLE_RATE, len(samples), "NONE", "not compressed"))
        wav.writeframes(array("h", samples).tobytes())
    return output.getvalue()


def validate(name, data, duration_ms):
    with wave.open(BytesIO(data), "rb") as wav:
        expected_frames = duration_ms * FRAMES_PER_MS
        if wav.getparams()[:5] != (1, 2, SAMPLE_RATE, expected_frames, "NONE"):
            raise SystemExit(f"{name}: unexpected WAV format or duration")
        samples = array("h")
        samples.frombytes(wav.readframes(expected_frames))

    if len(samples) != expected_frames or samples[0] != 0 or samples[-1] != 0:
        raise SystemExit(f"{name}: incomplete audio or non-silent endpoints")
    if not 5_000 <= max(map(abs, samples)) <= 16_000:
        raise SystemExit(f"{name}: peak outside the notification level range")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="verify without writing")
    args = parser.parse_args()
    directory = Path(__file__).resolve().parent
    receive = pop(90, seed=27, filter_shift=3, peak=9_200)
    alert = (
        pop(60, seed=41, filter_shift=2, peak=10_000)
        + [0] * (28 * FRAMES_PER_MS)
        + pop(75, seed=93, filter_shift=2, peak=12_000)
    )
    for name, samples, duration_ms in (
        ("receive.wav", receive, 90),
        ("alert.wav", alert, 163),
    ):
        path = directory / name
        expected = encode(samples)
        validate(name, expected, duration_ms)
        if args.check:
            if not path.exists() or path.read_bytes() != expected:
                raise SystemExit(f"{name}: missing or differs; regenerate with {Path(__file__).name}")
        else:
            path.write_bytes(expected)
        print(f"{'Verified' if args.check else 'Wrote'} {name} ({duration_ms} ms)")


if __name__ == "__main__":
    main()
