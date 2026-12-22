# iid_layout_tests.rs

Source: `backend/hifishifter-plugin/src/vst3/iid_layout_tests.rs`

The IID bytes sent to the host must match the platform's `INLINE_UID` expansion byte for byte.

## Why this deserves its own file

These assertions pin a **cross-platform convention**, not an implementation detail of the
module. A change such as "tidy `platform_iid` into `uid_guid`" would make every
plug-in-to-host `queryInterface` fail silently on Linux and macOS (the host returns a null
pointer and the log shows only one line, `available=false`), while everything works on
Windows. That is one of the hardest classes of regression to catch in CI.

## Why it hangs off `vst3_abi` and not the VST3 shell

It tests the layout convention of the vocabulary layer. After the shell moved away, the shared
layer still pins this convention itself: `editor/routing.rs`, `editor/gui/linux.rs` and
`host/reaper/` all use it.

## `the_platform_iid_matches_the_inline_uid_macro`

The expected values come verbatim from `INLINE_UID` for `IReaperHostApplication` in
`reaper_vst3_interfaces.h`. Why it is the sample: it is the interface whose absence breaks the
whole ARA identity chain, and the two byte strings were independently observed in the field
twice: the REAPER binary holds only the per-word big-endian string, while the plug-in's mock
host experiment sent the COM layout string.
