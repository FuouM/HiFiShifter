# mod.rs

Source: `backend/hifishifter-kernel/src/param_blocks/mod.rs`

This module is the single param-block implementation shared by the App, ARA and VST Capture:
Take source-domain identity + Track user overlay + derived projection view. Curves remain
authoritative in root project frames via `editor::param_authority`; this module only owns the
identity, editing and display projection of discrete segments.

Maintenance constraints: `ParamBlockView` is never authoritative and must be cleared before a
project is saved. No legacy absolute-frame block model or merge/interval records may be revived
here.

## `source_digest`

Identifies which source an analysis result belongs to.

Why it lives in `param_blocks`: a block's only identity is "which Take, which source interval"
(`TakeKey` / `TakeSpan`). Syllable analysis is also a source-domain derivative, and deciding
whether it still belongs to the current Take needs the same identity criterion. The command
layer (persisting analysis) and history restore (moving analysis on undo) share this one
function so they cannot drift apart.

Why it excludes the source window: Slip / Trim only change the window, not the material, so the
analysis stays valid. Only path / fingerprint / size / duration / sample rate / frame period
changes count as a different source.

Why the version tag is v2: the digest composition changed (from "view-dependent path + file
metadata" to "view-independent content identity"). Without bumping the version, digests written
under the old scheme would be compared against digests computed under the new one and always
conclude "source changed", re-running syllable analysis on every load.

Why there is only one identity: see `crate::state::ClipContentIdentity`. Syllable analysis is a
source-domain derivative, so deciding whether it still belongs to the current Take must use the
same identity as the content key. Otherwise the same clip yields two digests depending on
whether it has been materialized (observed symptom: GAME re-ran on every reload).

Why the generation is read from the registry: `pitch_analysis::cache::content_generation` is the single
authority.

## `timeline_equal_except_blocks`

Pure block-boundary edits do not trigger an audio re-render: when comparing audio fingerprints,
both the edit set and the derived view are stripped, since neither contributes to the sound.
