# dockSchema.ts

Source: `frontend/src/features/dock/dockSchema.ts`

Layout defaults, normalization and migration.

## Why the backend stores only raw JSON and all validation lives here

The layout schema adds and removes fields repeatedly as features evolve. If the backend took it in a strongly typed struct, every evolution would require changing Rust, adding a serde default, and handling migration of old files — while the only user of this data has always been the frontend. This is consistent with the existing decision for `paramAxisUnits` (the backend only passes through and stores; the frontend settles value legality).

## Why normalization does not "fall back to default wholesale"

A user may have spent ten minutes arranging a layout they like; no single broken field should lose all of it. Here it is repaired item by item: drop unregistered panels, fix `active`, prune empty groups, clamp out-of-range sizes; only when the **tree is entirely unusable** does it fall back to the default. Keeping a `.bak` as a safety net when a config file is corrupted is the same idea (see `save_config` in `config/store.rs`).

## Why the default layout contains only the two main forms

Panel registration happens at module load time, while the Redux initial state is computed even earlier at module evaluation time — reading the registry here would likely read an empty table and produce a UI without a timeline. So the default layout hard-codes only the constant ids of the two main forms; the other panels are filled in by `ensureRegisteredPanels()` after registration completes, as "closed" form records.
