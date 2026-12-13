# index.ts

Source: `frontend/src/sdk/index.ts`

HiFiShifter extension API (`@hs/sdk`) — the **only public entry**.

## Why this file is needed

Review conclusion: the dock kernel itself is already prepared for extension — the panel registry is runtime-mutable and subscribable, built-in panels and future third-party panels go through the **exact same** registration path, and the header comment of `dockApi.ts` already says "these functions are what will be exposed when the API is opened". What was missing is everything **around** the kernel: no public entry, no compilable types, no UI primitives, and panel configuration that was readable but not writable.

This file supplies the one thing "public entry": a third party only needs `import { ... } from "@hs/sdk"`, with no need to know the internal paths of `src/features/dock/...`.

## Layering

| Layer            | Content                                                              | Stability                                     |
| ---------------- | -------------------------------------------------------------------- | --------------------------------------------- |
| Tokens           | CSS variables `--qt-*` (see `src/index.css`)                         | **Most stable**, `var()` can be read directly |
| Primitives       | `AppButton` / `AppDialog` / `AppContextMenu` / …                     | Evolves monthly                               |
| Composite shells | Interaction protocol of `AppDialog` (Enter/Esc/shortcut suppression) | May be refactored internally                  |
| Panels           | `registerPanel` / `DockPanelProps` / `dockApi`                       | Contract, versioned                           |

## Stability promises

- `SDK_VERSION` is the **contract version**, not the app version. Breaking changes must increment it.
- A panel id, once published, cannot be changed: it is written into users' saved layouts (the normalization in `dockSchema` discards records of "panel no longer exists").
- Types exported by this file are treated as contract; internal types not exported here are **mutable at any time**.
