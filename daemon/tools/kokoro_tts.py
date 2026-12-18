#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["kokoro-onnx>=0.6.1,<0.7", "soundfile>=0.14,<0.15"]
# ///
"""Speak a narrator line with Kokoro-82M: text on stdin, a 16-bit WAV to the path in argv[1].

The daemon's narrator (docs/design/NARRATOR.md) runs it as its `tts_cmd`:

    uv run -q --script daemon/tools/kokoro_tts.py OUT.wav < text

Model files: $KOKORO_DIR (default ~/tools/kokoro) holds kokoro-v1.0.onnx and voices-v1.0.bin.
Voice: $KOKORO_VOICE (default af_heart). Speed: $KOKORO_SPEED (default 1.1).
"""

import os
import sys
from pathlib import Path


def main(argv: list[str] | None = None) -> int:
    """Writes the WAV; returns 0, or 2 on a usage error."""
    argv = sys.argv[1:] if argv is None else argv
    if len(argv) != 1:
        print("usage: kokoro_tts.py OUT.wav < text", file=sys.stderr)
        return 2
    text = sys.stdin.read().strip()
    if not text:
        print("kokoro_tts: no text", file=sys.stderr)
        return 2
    import soundfile  # type: ignore[import-untyped]
    from kokoro_onnx import Kokoro

    home = Path(os.environ.get("KOKORO_DIR", Path.home() / "tools" / "kokoro"))
    tts = Kokoro(str(home / "kokoro-v1.0.onnx"), str(home / "voices-v1.0.bin"))
    voice = os.environ.get("KOKORO_VOICE", "af_heart")
    speed = float(os.environ.get("KOKORO_SPEED", "1.1"))
    samples, rate = tts.create(text, voice=voice, speed=speed, lang="en-us")
    soundfile.write(argv[0], samples, rate, subtype="PCM_16")
    return 0


if __name__ == "__main__":
    sys.exit(main())
