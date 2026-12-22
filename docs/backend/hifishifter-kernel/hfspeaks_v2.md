# hfspeaks_v2.rs

Source: `backend/hifishifter-kernel/src/hfspeaks_v2.rs`

HFSPeaks v2 multi-level mipmap peak format. It is modeled on REAPER's REAPEAKS format and
stores peak data at several resolutions, so waveforms render quickly at any zoom level.

## File layout

```text
Header (48 bytes)
├─ Magic: "HFSP" (4 bytes)
├─ Version: u16 (2 bytes)
├─ Channels: u16 (2 bytes)
├─ Sample Rate: u32 (4 bytes)
├─ Total Frames: u64 (8 bytes)
├─ Source File Size: u64 (8 bytes)
├─ Source Modified (ns): u64 (8 bytes)
├─ Mipmap Count: u32 (4 bytes)
└─ Reserved: [u8; 8]

Mipmap Headers (n × 16 bytes)
├─ Division Factor: u32 (samples per peak)
├─ Peak Count: u32
└─ Data Offset: u64

Mipmap Data
├─ Level 0: peak_count × channels × 8 bytes (min: f32, max: f32)
├─ Level 1: ...
└─ Level n: ...
```
