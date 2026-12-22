# waveformBinaryCodec.ts

Source: `frontend/src/utils/waveformBinaryCodec.ts`

Waveform binary protocol parser

Parses the binary data returned by the backend `get_waveform_mipmap_binary`. The backend transports it Base64-encoded, and the frontend decodes it and parses it by the following protocol:

Protocol format v2 (current): `[Header 28B] [ch0_min f32[]] [ch0_max f32[]] [ch1_min] [ch1_max] ...`

Header:

| Bytes       | Field                                   |
| ----------- | --------------------------------------- |
| bytes 0-3   | magic "WFPK" (4 bytes)                  |
| bytes 4-7   | format_version = 2 (u32, little-endian) |
| bytes 8-11  | sample_rate (u32, little-endian)        |
| bytes 12-15 | division_factor (u32, little-endian)    |
| bytes 16-19 | peak_count (u32, little-endian)         |
| bytes 20-23 | level (u32, little-endian)              |
| bytes 24-27 | channels (u32, little-endian)           |

Peak data is arranged **in blocks per channel** (ch0_min → ch0_max → ch1_min → ch1_max …), each block `peak_count × f32`.

Protocol format v1 (fallback for old backends): `[Header 20B] [min f32[]] [max f32[]]`, with no format_version/channels fields; the data is a single envelope merged across channels, parsed as channels=1.
