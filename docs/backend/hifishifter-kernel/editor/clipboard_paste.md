# clipboard_paste.rs

Source: `backend/hifishifter-kernel/src/editor/clipboard_paste.rs`

Plans one range write from external clipboard anchors.

## Why a planning layer exists

The VocalShifter clipboard holds **discrete anchors** (one row per sample point), while the
single write entry of the parameter authority takes a **continuous range plus a `present`
bitmap** (see `ParamAuthority::write_range`). If every caller wrote its own rules for
translating "anchors + selection + gap filling" into "which frame gets which value", users
would see differences that only show up in the field, such as "the app pastes a continuous
curve, the plugin pastes a jagged one".

This module is pure computation: it touches neither the timeline nor the host. Both sides
can therefore share one set of semantics, and every contract can be pinned by a direct test.
