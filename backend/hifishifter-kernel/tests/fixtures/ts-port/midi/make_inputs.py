# Writes inputs.json: synthetic standard MIDI files (hex) for tests/ts_port_midi_import.rs.
# Run: python3 make_inputs.py > inputs.json
import struct, json
def vl(n):
    out=[n&0x7f]; n>>=7
    while n: out.insert(0,(n&0x7f)|0x80); n>>=7
    return bytes(out)
def chunk(id,data,ln=None): return id+struct.pack(">I",len(data) if ln is None else ln)+data
def hdr(fmt,ntr,div,ln=6): return chunk(b"MThd",struct.pack(">HHH",fmt,ntr,div)[:ln] if ln<=6 else struct.pack(">HHH",fmt,ntr,div)+b"\0"*(ln-6))
def trk(evs): return chunk(b"MTrk",b"".join(vl(d)+bytes(e) for d,e in evs))
def meta(t,data): return [0xFF,t]+list(vl(len(data)))+list(data)
EOT=meta(0x2F,b"")
cases={}
# 1 rich format-1 file
t0=trk([(0,meta(0x03,b"Conductor")),(0,meta(0x51,b"\x07\xa1\x20")),(0,meta(0x58,bytes([3,3,24,8]))),(0,meta(0x59,bytes([0xFE,1]))),
        (960,meta(0x51,b"\x09\x27\xc0")),(480,meta(0x58,bytes([4,9,24,8]))),(0,meta(0x51,b"\x07")),(10,EOT)])
t1=trk([(0,meta(0x03,b"  Lead\xff ")),(0,meta(0x01,b"hello")),(0,meta(0x06,b"verse")),(0,meta(0x20,b"\x13")),(0,meta(0x21,b"\x85")),(0,meta(0x60,b"\x01\x02")),(0,meta(0x00,b"\x00\x05")),
        (0,meta(0x54,bytes([0x20|1,2,3,4,5]))),
        (0,[0xC1,5]),(0,[0xB1,101,0]),(0,[100,0]),(0,[38,50]),(0,[6,12]),
        (0,[0x91,60,100]),(120,[0x91,64,90]),(120,[0xE1,0x00,0x50]),(120,[0x81,60,40]),(0,[64,0x00]) ,
        (60,[0x91,62,80]),(60,[0x91,62,70]),(60,[0x91,62,0]),(60,[0x81,62,10]),
        (0,[0xA1,62,33]),(0,[0xD1,44]),(0,[0xF0,3,0x7e,0x01,0xf7]),(0,[0xF7,2,0x90,0x40]),
        (30,[0xB1,100,1]),(0,[6,24]),(0,[0x91,70,50]),(240,[0xE1,0x7f,0x7f]),(240,[0x91,72,60]),(5,EOT)])
t2=trk([(0,meta(0x03,b"")),(0,meta(0x03,b"Second")),(0,[0x92,48,30]),(480,[0x82,48,0]),(0,[0x92,50,30]),(100,[0x90,52,40]),(0,EOT)])
cases["rich"]=hdr(1,3,480)+t0+t1+t2
# 2 no tempo, format 0
cases["no_tempo"]=hdr(0,1,96)+trk([(0,[0x90,60,100]),(96,[0x80,60,0]),(48,[0x90,67,80]),(96,[0x90,67,0]),(0,EOT)])
# 3 SMPTE 25fps x 40
cases["smpte"]=hdr(0,1,(0x100-25)<<8|40)+trk([(0,[0x90,55,100]),(500,[0x80,55,0]),(1000,[0x90,57,90]),(0,EOT)])
# 4 RIFF RMID wrapper with odd pad chunk and unknown chunk between tracks + truncated last chunk
smf=hdr(1,2,240)+chunk(b"XTRA",b"junk!")+trk([(0,[0x90,65,100]),(240,[0x80,65,0])])+chunk(b"MTrk",b"\x00\x90\x41\x64\x81\x70\x80\x41",ln=50)
riff=b"RMID"+b"TSIL"+struct.pack("<I",3)+b"zzz\0"+b"data"+struct.pack("<I",len(smf))+smf
cases["rmid"]=b"RIFF"+struct.pack("<I",len(riff))+riff
# 5 truncated events: system common status ends the track; keysig with 1 byte; data byte with top bit
cases["truncated"]=hdr(1,3,480)+trk([(0,[0x90,60,100]),(480,[0xF1,0x10]),(0,[0x90,61,100])])+trk([(0,[0x90,62,100]),(100,meta(0x59,b"\x01")),(0,[0x80,62,0])])+trk([(0,[0x90,63,100]),(100,[0x80,0x3f,0x90]),(0,[0x80,63,0])])
# 6 duplicate header and malformed later chunk end the file
cases["dup_header"]=hdr(1,2,480)+trk([(0,[0x90,60,100]),(10,[0x80,60,0])])+hdr(1,2,480)+trk([(0,[0x90,61,100])])+chunk(b"MThd",b"\x00")+trk([(0,[0x90,62,100])])
# 7 note running status without status at start, varlen at EOF, many-byte varlen
cases["running_bad"]=hdr(0,1,480)+trk([(0,[0x3c,0x40])])+b""
cases["long_varlen"]=hdr(0,1,480)+chunk(b"MTrk",b"\x81\x80\x80\x00\x90\x3c\x40\xff\xff\xff\xff\x7f\x80\x3c\x00\x00\xff\x2f")
# 8 time sig pow 6, zero tempo, tempo before notes in same track (format 0)
cases["odd_meta"]=hdr(0,1,480)+trk([(0,meta(0x58,bytes([6,6,24,8]))),(0,meta(0x51,b"\x00\x00\x00")),(0,[0x90,60,90]),(480,meta(0x51,b"\x07\xa1\x20")),(480,[0x80,60,0]),(0,EOT)])
# 9 bend range from CC 38 after CC 6, a bend at a note-on tick, SMPTE 29.97, a cut varlen slice
cases["bend_range"]=hdr(0,1,480)+trk([(0,[0xB0,101,0]),(0,[100,0]),(0,[6,1]),(0,[38,50]),(0,[0x90,60,100]),(0,[0xE0,0,0x60]),(240,[0xE0,0,0x20]),(240,[0x80,60,0]),
    (0,[0x90,61,90]),(120,[0x80,61,0]),(0,[0xFF,0x01,0x10]+list(b"abc"))])
cases["smpte29"]=hdr(0,1,(0x100-29)<<8|80)+trk([(0,[0x90,55,100]),(1000,[0x80,55,0]),(0,[0xFF,0x01])])
cases["smpte_offset"]=hdr(0,3,480)+trk([(0,meta(0x03,b"A")),(0,meta(0x03,b"B")),(0,meta(0x54,bytes([0x20|1,0,0,25,0]))),(0,[0x90,60,1])])+trk([(0,meta(0x54,bytes([24,0,0,0,0]))),(0,[0x90,60,1])])+trk([(0,meta(0x54,bytes([0x60|23,59,59,29,99]))),(0,[0x90,60,1]),(10,meta(0x03,b"x"))])
# errors
cases["err_not_midi"]=b"RIFX0000"
cases["err_short"]=b"MTh"
cases["err_header_len"]=chunk(b"MThd",b"\x00\x01")
cases["err_format"]=hdr(3,1,480)
cases["err_fps"]=hdr(0,1,(0x100-23)<<8|4)
cases["err_track_first"]=b"RIFF"+struct.pack("<I",4+8+8)+b"RMID"+b"data"+struct.pack("<I",8)+b"MTrk\0\0\0\0"
cases["err_no_header"]=b"RIFF"+struct.pack("<I",4+8)+b"RMID"+b"data"+struct.pack("<I",0)
cases["err_no_data"]=b"RIFF"+struct.pack("<I",4)+b"RMID"
cases["err_not_rmid"]=b"RIFF"+struct.pack("<I",4)+b"WAVE"
cases["empty_tracks"]=hdr(1,0,480)
print(json.dumps({k:v.hex() for k,v in cases.items()},indent=0))
