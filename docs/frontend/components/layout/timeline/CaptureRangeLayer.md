# CaptureRangeLayer.tsx

Source: `frontend/src/components/layout/timeline/CaptureRangeLayer.tsx`

The **live capture bands** on the timeline: the project ranges that are growing while capture is running.

## Why it must exist

During capture something on screen **must be moving**. The backend sends the capture band geometry every 200 ms. If nothing is drawn, the user sees a "0.0 seconds captured" number on the transport bar and a completely static timeline. That is the source of the feeling of "not knowing what I have captured".

## Why there are multiple bands

While capturing, the user can jump the playback cursor to any position and keep recording. A union would draw "recorded 0..3 s, jumped to 30 s, recorded 30..33 s" as one continuous 0..33 s band, although nothing was recorded in the 27 s in between. That is a lie. The backend therefore sends a list of covered ranges, and this layer draws them one by one.

## Why the right edge follows the cursor every frame

The backend reading is **5 Hz** (`captureStore.POLL_MS = 200`), while the cursor is "host push + rAF interpolation". If the band were drawn from the readings only, it would jump forward one step every 200 ms. This is the "stutter" the user described. The right edge and the position line now both read the **same visual playhead** (60 Hz, see `visualPlayheadBus`), capped by `MAX_LEAD_SEC` so they never run into a gap.

## Why the content coordinate system

Elements in the layer are laid out with `sec × pxPerSec` (the same convention as the snap highlight layer). Scrolling is followed by the host translating the whole layer. Nothing inside the layer is re-laid out.

## Why edges must go through `devicePixelLine`

The bands and the position line previously used CSS `width: 1` and `borderRadius: pill`. At dpr = 1.25 / 1.5, 1 CSS px is 1.25 / 1.5 physical pixels, so the edge lands on half a physical pixel and is anti-aliased. This is the cause of the user-reported "edge line width fluctuates between 1px and 2px".
