# paramFramesBinaryCodec.ts

Source: `frontend/src/components/layout/pianoRoll/paramFramesBinaryCodec.ts`

Parameter curve binary protocol parser

Parses the curve data returned by the backend `get_param_frames` (`binary=true`). The backend transmits it Base64-encoded, and this module decodes it and parses by the following protocol.

## Protocol format

```
PFB2: [magic "PFB2"][count u32][flags u32][reserved u32][orig f32[count]][edit f32[count]][edited u8[count]]
PFB1: [magic "PFB1"][count u32][orig f32[count]][edit f32[count]]   (read-only compatibility)
```

It pairs with the backend `commands/params.rs::encode_param_frames_binary`; a change on either side must be synchronized with the other.

## Why binary

Parameter curves are stored per frame (fp about 5~6ms), and on long audio at low zoom one fetch can reach hundreds of thousands of frames. Under the JSON number[] scheme that is hundreds of thousands of numeric literals: slow to serialize, about 4 times the size of binary, and parsing would block the main thread for a long time. After switching to Base64 + Float32Array:

- the size shrinks about 4 times (f32 fixed-width vs numeric literals);
- decoding builds a Float32Array view at once with DataView, close to zero-copy.
