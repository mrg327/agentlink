# /// script
# dependencies = ["detools==0.53.1"]
# ///
"""Delta-OTA fixture (issue ef2c): base.bin -> new.bin, and python.patch by the reference detools.

The patch is sequential, bsdiff, heatshrink window 11 lookahead 10. Device and daemon tests apply
every *.patch here to base.bin and expect new.bin. Regenerate from this directory:
uv run gen.py
"""

# Deterministic synthetic "firmware" pair for delta-OTA tests; patch made by the reference detools.
import hashlib
import io
import random
import struct

import detools  # type: ignore[import-untyped]

r = random.Random(20261113)
words = [r.getrandbits(32) for _ in range(512)]


def blob(n: int) -> bytes:
    """Code-like bytes: repeated words with small variation."""
    out = bytearray()
    while len(out) < n:
        out += struct.pack("<I", r.choice(words) ^ (r.getrandbits(4)))
    return bytes(out[:n])


base = bytearray(blob(49152))
new = bytearray(base)
new[10000:10000] = blob(300)  # inserted function
new[30000:32048] = blob(2048)  # rewritten region
for i in range(20000, len(new) - 4, 64):  # shifted pointers
    v = struct.unpack_from("<I", new, i)[0]
    struct.pack_into("<I", new, i, (v + 300) & 0xFFFFFFFF)
del new[45000:45100]  # removed code
new += b"\x00" * 7 + blob(93)  # odd tail
p = io.BytesIO()
detools.create_patch(
    io.BytesIO(bytes(base)),
    io.BytesIO(bytes(new)),
    p,
    compression="heatshrink",
    heatshrink_window_sz2=11,
    heatshrink_lookahead_sz2=10,
)
with open("base.bin", "wb") as f:
    f.write(base)
with open("new.bin", "wb") as f:
    f.write(new)
with open("python.patch", "wb") as f:
    f.write(p.getvalue())
assert detools.apply_patch(io.BytesIO(bytes(base)), io.BytesIO(p.getvalue()), io.BytesIO()) == len(
    new
)
print(len(base), len(new), len(p.getvalue()), hashlib.sha256(new).hexdigest())
