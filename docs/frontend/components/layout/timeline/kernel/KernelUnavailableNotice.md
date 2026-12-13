# KernelUnavailableNotice.tsx

Source: `frontend/src/components/layout/timeline/kernel/KernelUnavailableNotice.tsx`

Timeline render kernel · "unavailable" notice UI.

## Main content

The UI shown in place of the timeline track area when WebGL2 is unavailable: a title, the reason, a troubleshooting checklist sorted by hit probability, and diagnostic information that can be copied in one click.

## Purpose: why it must be a "self-service troubleshooting" UI

The kernel is the only render path. There is no Canvas2D fallback, so this UI is **all** the user can see in the failure scenario. It therefore cannot be a line of red text: it must let the user (or whoever provides support) judge the cause and collect diagnostic information. It was confirmed by measurement that WebGL2 **is available** in CPU-only environments (including machines without a GPU) (ANGLE + SwiftShader software rasterization); only configurations such as explicitly forbidding software rasterization fail, so the checklist is sorted by actual hit probability.

## What it does not do

- It provides no "retry" button: the failure cause (no GL) does not heal within a session, and retrying would only flood the log.
- It does not silently degrade or show a blank: better to report an explicit error than to let the user face a UI with no content.

## Relation to other modules

- Upstream: `TimelinePanel` renders this component when `isKernelAvailable()` is false.
- Downstream: `collectGlDiagnostics()` provides the diagnostic data; the clipboard write follows this project's existing `navigator.clipboard` + `execCommand` fallback pattern (see `TimelinePanel`'s copy playhead time).
- Independence: depends only on i18n and the diagnostics module; does not read Redux.
