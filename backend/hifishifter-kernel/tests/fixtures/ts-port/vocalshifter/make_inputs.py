# Writes the VocalShifter import inputs for tests/ts_port_vocalshifter_import.rs: synthetic
# .vshp projects (VSPD block layout, see interchange/vocalshifter/format.rs) and tiny media.
# Run from this folder: python3 make_inputs.py
# Only hound-readable WAVs (16/24/32-bit int, 32-bit float): the TS port has no media probe
# for the formats the kernel decodes with symphonia.
import math, struct

def wav(path, rate, channels, kind, bits, frames, freq):
    data = bytearray()
    for i in range(frames):
        for c in range(channels):
            v = 0.8 * math.sin(2 * math.pi * freq * (c + 1) * i / rate) * (1 - i / frames)
            if kind == "float":
                data += struct.pack("<f", v)
            elif bits == 16:
                data += struct.pack("<h", int(v * 32767))
            elif bits == 24:
                data += struct.pack("<i", int(v * 8388607))[:3]
            else:
                data += struct.pack("<i", int(v * 2147483647))
    tag = 3 if kind == "float" else 1
    block = channels * bits // 8
    fmt = struct.pack("<HHIIHH", tag, channels, rate, rate * block, block, bits)
    body = b"WAVE" + b"fmt " + struct.pack("<I", len(fmt)) + fmt + b"data" + struct.pack("<I", len(data)) + data
    open(path, "wb").write(b"RIFF" + struct.pack("<I", len(body)) + body)

def vl(n):
    out = [n & 0x7F]; n >>= 7
    while n: out.insert(0, (n & 0x7F) | 0x80); n >>= 7
    return bytes(out)

def midi(path):
    ev = [(0, b"\xff\x51\x03\x07\xa1\x20"), (0, b"\x90\x3c\x64"), (240, b"\x80\x3c\x00"), (0, b"\x90\x3e\x64"),
          (240, b"\xe0\x00\x50"), (240, b"\x80\x3e\x00"), (120, b"\x90\x40\x50"), (360, b"\x80\x40\x00"), (0, b"\xff\x2f\x00")]
    trk = b"".join(vl(d) + e for d, e in ev)
    open(path, "wb").write(b"MThd" + struct.pack(">IHHH", 6, 0, 1, 480) + b"MTrk" + struct.pack(">I", len(trk)) + trk)

TAG = {
    "PRJP": bytes([0x50, 0x52, 0x4A, 0x50, 0, 1, 0, 0]), "TRKP": bytes([0x54, 0x52, 0x4B, 0x50, 0, 1, 0, 0]),
    "ITMP": bytes([0x49, 0x54, 0x4D, 0x50, 0, 2, 0, 0]), "Itmp": bytes([0x49, 0x74, 0x6D, 0x70, 0, 1, 0, 0]),
    "Ctrp": bytes([0x43, 0x74, 0x72, 0x70, 0x60, 0, 0, 0]), "Time": bytes([0x54, 0x69, 0x6D, 0x65, 0x10, 0, 0, 0]),
}

def block(size, fields):
    b = bytearray(size)
    for off, fmt, v in fields:
        raw = v if isinstance(v, bytes) else struct.pack("<" + fmt, v)
        b[off:off + len(raw)] = raw
    return bytes(b)

def prjp(sr, sig, bpm): return TAG["PRJP"] + block(0x100, [(16, "i", sr), (20, "i", sig), (32, "d", bpm)])
def trkp(name, vol=1.0, muted=0, solo=0, sel=0):
    return TAG["TRKP"] + block(0x100, [(0, "", name.encode("shift_jis")), (64, "d", vol), (80, "i", muted), (84, "i", solo), (0x58, "i", sel)])
def itmp(path, track, start, sel=0):
    return TAG["ITMP"] + block(0x200, [(0, "", path.encode("shift_jis") + b"\0"), (0x104, "i", sel), (0x108, "i", track), (0x110, "d", start)])
def ctrp(pitch, disabled=0, formant=0, bre=0, dyn_orig=1.0, dyn_edit=1.0, vol=1.0, pan=0.0):
    return TAG["Ctrp"] + block(0x60, [(18, "h", disabled), (22, "h", pitch), (24, "h", formant), (26, "h", bre),
                                      (32, "d", dyn_orig), (40, "d", dyn_edit), (48, "d", vol), (56, "d", pan)])
def ext(algo, points=(), markers=()):
    out = TAG["Itmp"] + block(0x100, [(0x30, "h", algo)])
    for p in points: out += ctrp(**p)
    for o, n in markers: out += TAG["Time"] + struct.pack("<dd", o, n)
    return out
def project(blocks): return b"VSPD" + bytes(8) + struct.pack("<i", 0) + b"".join(blocks)

def points(n, base, step=0, **kw):
    out = []
    for i in range(n):
        p = {"pitch": base + step * i}
        if i % 17 == 5: p["disabled"] = 1
        if i % 23 == 0: p["pitch"] = 0
        p["formant"] = (i % 7) * 10 - 30
        p["bre"] = i % 5
        p["dyn_orig"] = 0.5 + (i % 3) * 0.25
        p["dyn_edit"] = 0.75 if i % 4 else 0.0
        p["vol"] = 0.5 + (i % 11) * 0.05
        p["pan"] = ((i % 9) - 4) / 8
        p.update(kw)
        out.append(p)
    return out

SR = 8000
wav("media/vox16.wav", SR, 1, "int", 16, 8000, 220)
wav("media/st24.wav", SR, 2, "int", 24, 4800, 330)
wav("media/f32.wav", SR, 1, "float", 32, 3200, 440)
wav("media/i32.wav", SR, 1, "int", 32, 2400, 550)
midi("media/melody.mid")
open("media/notes.txt", "w").write("not media\n")

main = project([
    prjp(SR, 3, 100.0),
    trkp("ボーカル", vol=0.8, sel=1), trkp("Mixed", vol=1.5, muted=1), trkp("Lead", solo=1), trkp("Empty"),
    b"JUNKJUNK",
    itmp("media/vox16.wav", 0, 0.1 * SR, sel=1), ext(0, points(200, 6000, 3), [(0, 0), (8000, 10000)]),
    itmp("./media/st24.wav", 1, 0.2 * SR), ext(1, points(120, 6400, -2), [(0, 0), (1600, 2000), (2400, 2800), (4800, 4000)]),
    itmp("media/f32.wav", 1, 0.5 * SR), ext(8, points(80, 0, 0)),
    itmp("media/melody.mid", 0, 1.5 * SR), ext(2, (), [(0, 0), (4000, 8000)]),
    itmp("media/missing.wav", 0, 0), ext(0),
    itmp("media/notes.txt", 2, 0), ext(0),
    itmp("media/i32.wav", 5, 2.0 * SR), ext(2, points(60, 7000, 1)),
    itmp("media/gone.mid", -1, 0), ext(1),
    itmp("media/clip.mp4", 2, 0.3 * SR), ext(1, points(20, 5500)),
    itmp("media/vox16.wav", 2, 3.0 * SR),
])
open("main.vshp", "wb").write(main)
open("minimal.vshp", "wb").write(project([prjp(0, 99, -5.0), trkp("Solo track")]))
open("no_project.vshp", "wb").write(project([trkp("x")]))
open("bad_magic.vshp", "wb").write(b"VSPX" + bytes(20))
open("short.vshp", "wb").write(b"VSPD")
# A middle segment reaching past the end of the source; two algorithms on one out-of-range track
# (the first item's synth mode wins); a 4-byte junk block that misaligns every later tag.
open("stretch.vshp", "wb").write(project([
    prjp(SR, 4, 90.0), trkp("Stretch"),
    itmp("media/st24.wav", 0, 0), ext(1, points(130, 6200, 1), [(0, 0), (4700, 4700), (5200, 6000)]),
    itmp("media/i32.wav", 9, 0.25 * SR), ext(2, points(70, 6600)),
    itmp("media/f32.wav", 9, 0.5 * SR), ext(0, points(90, 6700)),
    b"ABCD", trkp("lost"), itmp("media/vox16.wav", 0, 0),
]))
open("zero_rate.vshp", "wb").write(project([prjp(0, 0, 0.0), trkp("z"), itmp("media/i32.wav", 0, 2), ext(0, points(10, 6000))]))
