#!/usr/bin/env python3
"""Writes the synthetic WAVs of the channel-policy parity fixture (stage E6).

Run from anywhere: `python3 make_inputs.py`. Deterministic (fixed formulas, no RNG), so a rerun
leaves the files byte-identical. Every file is 8 kHz and small.
"""

import math
import os
import struct

HERE = os.path.dirname(os.path.abspath(__file__))
RATE = 8000


def tone(i, f=220.0, amp=0.5):
    return amp * math.sin(2 * math.pi * f * i / RATE)


def chunk(cid, body):
    return cid + struct.pack("<I", len(body)) + body


def wav(name, frames, channels, bits=16, fmt="int", extensible=False, extra=b""):
    """`frames`: list of per-frame tuples of floats in [-1, 1]."""
    width = bits // 8
    block = channels * width
    if extensible:
        guid_tail = bytes([0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71])
        sub = struct.pack("<H", 3 if fmt == "float" else 1) + guid_tail
        fmt_body = struct.pack("<HHIIHHHHI", 0xFFFE, channels, RATE, RATE * block, block, bits, 22, bits, 0) + sub
    else:
        tag = 3 if fmt == "float" else 1
        fmt_body = struct.pack("<HHIIHH", tag, channels, RATE, RATE * block, block, bits)
    data = bytearray()
    for frame in frames:
        for v in frame:
            if fmt == "float":
                data += struct.pack("<f", v)
            elif bits == 8:
                data += struct.pack("<B", max(0, min(255, int(round(v * 127)) + 128)))
            elif bits == 16:
                data += struct.pack("<h", int(round(v * 32767)))
            elif bits == 24:
                data += struct.pack("<i", int(round(v * 8388607)))[:3]
            else:
                data += struct.pack("<i", int(round(v * 2147483647)))
    body = b"WAVE" + chunk(b"fmt ", fmt_body) + extra + chunk(b"data", bytes(data))
    with open(os.path.join(HERE, name), "wb") as f:
        f.write(b"RIFF" + struct.pack("<I", len(body)) + body)


def main():
    n = RATE  # 1 s
    wav("fake16.wav", [(tone(i), tone(i)) for i in range(n)], 2)
    wav("true16.wav", [(tone(i), tone(i, 330.0)) for i in range(n)], 2)
    # R = L plus a ripple under the default 1% tolerance (but over 0.1%).
    wav("near24.wav", [(tone(i), tone(i) + 0.004 * math.sin(i * 0.37)) for i in range(n)], 2, bits=24)
    # 6 s, identical except a burst at frames 3000..3500: between the first two default
    # windows (0..2000 and 4181..6181), so sampling misses it and a full scan does not.
    long = []
    for i in range(6 * RATE):
        l = tone(i)
        long.append((l, l + (0.3 if 3000 <= i < 3500 else 0.0)))
    wav("burst16.wav", long, 2)
    wav("fake32.wav", [(tone(i), tone(i)) for i in range(n)], 2, bits=32)
    wav("truef32.wav", [(tone(i), tone(i) * 0.5) for i in range(n)], 2, bits=32, fmt="float")
    # IEEE float at 16 bits: hound refuses it and so does the media probe.
    wav("badf16.wav", [(tone(i), tone(i)) for i in range(n)], 2, fmt="float")
    wav("mono16.wav", [(tone(i),) for i in range(n)], 1)
    # Three channels: the first two identical, the third not (only L/R are compared).
    wav("three16.wav", [(tone(i), tone(i), tone(i, 500.0)) for i in range(n)], 3)
    wav("ext24.wav", [(tone(i), tone(i)) for i in range(n)], 2, bits=24, extensible=True)
    wav("list16.wav", [(tone(i), tone(i)) for i in range(n)], 2, extra=chunk(b"LIST", b"INFOISFT\x06\x00\x00\x00hfs!\x00\x00"))
    wav("empty16.wav", [], 2)
    # 8-bit: hound refuses it, so the kernel decodes it as a container (Symphonia).
    wav("fake8.wav", [(tone(i), tone(i)) for i in range(n)], 2, bits=8)
    wav("mono8.wav", [(tone(i),) for i in range(n)], 1, bits=8)


if __name__ == "__main__":
    main()
