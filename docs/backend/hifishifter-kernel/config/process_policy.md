# config/process_policy.rs

Source: `backend/hifishifter-kernel/src/config/process_policy.rs`

## `LOOP_NEW_CLIPS_DEFAULT`

The process-wide effective value of "enable looping for new audio blocks" (default true). It
is synchronized by `commands::ui_settings::get_ui_settings` / `save_ui_settings` on load and
save, for creation points that cannot reach `AppState` (`TimelineState::add_clip`, importers,
old-project migration).

## `REAPER_AUTO_TAKE_PITCH_WRITE`

Process-wide effective value of "auto write take pitch" (default off), synchronized by
`ui_settings_apply::apply` on load and save, like `SYNC_EDITS_ACROSS_TAKES` /
`CHANNEL_IMPORT_POLICY`.

Why consumers cannot read `UiSettings` directly: the consumer is the **session actor
heartbeat** (one round every 100 ms), and cloning the whole settings each round just to read
one boolean is out of all proportion (same reason as the automatic import of
`REAPER_AUTO_TAKE_PITCH`).

## `CHANNEL_IMPORT_POLICY`

Process-wide effective value of the import channel policy (default "smart conversion"),
synchronized by `commands::ui_settings` on load and save for creation points that cannot
reach `AppState`, like `LOOP_NEW_CLIPS_DEFAULT` / `SYNC_EDITS_ACROSS_TAKES`.

## `UNVOICED_PITCH_POLICY`

Process-wide effective value of the unvoiced-frame fill policy (default `bridge`), delivered
by `ui_settings_apply::apply` and read at the export boundary
(`pitch_editing::take_pitch_fill_policy`). The plugin and the standalone app share one
`app_config.json`, so this single cell decides the export behaviour of both sides, with no
second mechanism.

## `set_unvoiced_pitch_policy`

**Lenient parsing**, invalid values fall back to the default. Why no dedup and no report of a
failed validation: it is a plain assignment costing nothing, while an inconsistency such as
"the config says `dry` but export runs `bridge`" has no other signal to expose it.

## `channel_policy_test_guard`

Test-only: serializes every test that rewrites **process-wide settings** (import channel
policy, loop default, sync edits across takes ...). They are process-level singletons and
`cargo test` runs cases in parallel; one case setting `off` while another relies on `smart`
would fail randomly. Every test touching these globals must take this lock.

Why not `#[cfg(test)]`: the app side has tests too (such as `project_tests.rs`) that need it
and run in **another crate's test build**, where the kernel's `#[cfg(test)]` is invisible. It
is only a lock, and a few dozen bytes of static in a release build is not worth a
conditional-compilation branch.
