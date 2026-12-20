# format_feature_boundary.rs

Source: `backend/hifishifter-plugin/tests/format_feature_boundary.rs`

Format feature boundary: the companion / format features of `ara2-bridge` are decided only by
the **final cdylib**.

## Why a test and not human review

The shared layer (`hifishifter-plugin`) once pinned `ara2-bridge features = ["vst3"]`, so every
format shell was forced to carry the ARA-to-VST3 C++ companion shim and to check out the VST3
SDK; the CLAP CI checking out vst3sdk came from exactly this (the old comment admitted it).
Once the bare `companion` feature (`third-party/ara2-bridge/PATCHED.md`) made "only the binding
layer, no format" possible, this boundary has to be pinned; otherwise the next "just add a
feature" brings the SDK requirement back into every shell.

The technique is the same as `no_tauri_in_dependency_tree.rs`: `cargo tree` rather than
`cargo metadata` (the latter lists the whole workspace, so the criterion would negate itself).

## Why the criterion holds only for a single `-p` build graph

Cargo takes the **union** of features over the build graph of one whole invocation: running
`cargo build -p hifishifter-vst3 -p hifishifter-clap` together gives ara2-bridge both
`vst3 + clap`, which is a **union within the contract** (the build.ps1 "compile once, assemble
twice" relies on it). The boundary criterion looks at the **declaration of a single package**,
so every check passes exactly one `-p`.

## Test notes

- The shared layer must not enable any **format** feature: it needs only `plugin` (semantic
  traits) and the bare `companion` (binding layer). SDK requirements (the C++ shims of vst3 /
  audio-unit-v2) can then no longer enter the dependency graph of the shared layer; the crate
  compiles without any SDK and CI needs no ARA/VST3 checkout.
- The CLAP shell enables only the `clap` format feature. The clap branch of the companion is
  pure Rust; the point of the check is that the promise "a CLAP build needs no VST3/ARA SDK"
  does not regress.
- The `test-support` feature is allowed only in the `[dev-dependencies]` of shells. It exposes
  the shared layer's test fixtures (test_allocator / test_host / MockHost /
  `test_support::workspace_fixture`) to consumers; if a **regular dependency** of a product
  build carried it, test-only process hooks and dead-code exemptions would end up in the
  artifact.
