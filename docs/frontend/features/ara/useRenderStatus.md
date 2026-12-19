# useRenderStatus.ts

Source: `frontend/src/features/ara/useRenderStatus.ts`

The single source of the reading shown by the status bar's "rendering" chip.

## Why this hook

The same piece of state has two authorities in two forms:

- standalone App: Redux `playbackRenderingActive` + `appStatusProgressBus`;
- plugin: the 250 ms snapshot of `plugin_get_apply_state` (`rendering_active` / `render_progress` / `render_audible_stale`).

Putting "which one to read" in one place means the status chip component does not need to know both channels.

## Why the delay lives in this layer

The backend already keeps "a dozen-millisecond empty round" out of the reading (see `RENDER_VISIBLE_AFTER_MS`), but **sampling** leaves a gap: a 4 Hz poll may catch a single true sample, so even a 250 ms job would flash the chip. The chip is a sentence for people, not telemetry — work shorter than one poll round trip should leave no trace on it. This hook uses the same "show delay / hide delay" as the parameter panel's `paramLoadingIndicator` (`RENDER_CHIP_SHOW_DELAY_MS` / `RENDER_CHIP_HIDE_DELAY_MS`); `active` therefore means a **visible** render, and `progress` is reported only while the chip is lit.

## `stale` no longer decides "who shows the percentage"

The old convention was "when stale, the left side yields to the right side's 「正在合成 N%」 (synthesizing N%)", but that right-side percentage only appears when `audible_state === "stale"` — a branch that **never holds** under ARA (with a snapshot it is never stale). Neither side showed it, so "rendering" had no percentage at all. Now the percentage is always carried by the left side, and `stale` is kept only as a reading.
