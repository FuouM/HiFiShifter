# waveformMipmapStore.ts

Source: `frontend/src/utils/waveformMipmapStore.ts`

Waveform mipmap cache manager (whole-file level)

Each audio file caches three levels of Float32Array data:

- L0 (div=16): fine level, close-range alignment, spp ≤ 512
- L1 (div=512): middle level, everyday editing, 512 < spp ≤ 1024
- L2 (div=4096): global level, preview / navigation, spp > 1024

## State management strategy

- Waveform binary data lives in an external Map (not in Redux, to avoid serialisation cost);
- File loading state can be notified to the UI via callbacks.

## Memory safety (hardened 2026-06-30)

- The file-level cache is limited to at most MAX_FILE_CACHE_SIZE entries (the 3-level mipmaps of one song usually occupy several MB), and the least recently accessed entries are evicted by LRU, preventing the frontend stutter / leaks caused by unbounded memory growth after long use.
- Cache reads and writes uniformly go through the three helpers cacheGet/cacheSet/touchLru, which centrally maintain the LRU order and capacity. The Map's own "insertion order = LRU order" is the basis of this implementation.
