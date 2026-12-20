# build_info.rs

Source: `backend/hifishifter-kernel/src/build_info.rs`

Build-time git information, baked into the binary by each crate's `build.rs` through
`rustc-env`. For a non-git build (for example a GitHub source zip) the variables are empty,
every reader returns `None`, and callers fall back to the plain version and the fixed
repository link.

## Why it lives in the kernel

This reading logic used to exist only in the standalone app (`src-tauri/src/build_info.rs`),
so the plugin could not use it: its About dialog could only report a bare crate version, with
no commit, no dirty flag, and a repository link that was always the frontend's hard-coded
fallback. The two forms **must report the same product identity**: when a user reports a bug
with a screenshot of the plugin, the developer has to locate the same source.

## Why the version is a parameter instead of `env!("CARGO_PKG_VERSION")`

The kernel is a **dependency**; its `CARGO_PKG_VERSION` is the kernel's own version
(`0.1.0`), not the product version (`0.1.0-beta.15`). Reading it in the kernel would make the
About dialogs of both the app and the plugin fall back to the kernel version, which is exactly
the kind of error this module fixes, only committed in another place. So the **caller** passes
the version: the app its own crate version, the plugin its own. Their equality is pinned by
`hifishifter-plugin/tests/version_parity.rs`.

## `probe`

`commit_full()` being `None` has two causes with different handling: "no git in the build
environment" must not turn the gate test red, while "the build script is not wired at all"
must. Only by recording separately whether the probe ran can the test tell them apart, and
"the kernel crate never had a build script" is a defect that really happened in this
repository.

## `about_payload`

Why one function instead of letting two hosts build JSON themselves: the plugin's
`get_about_info` and the app's must be **field-for-field the same shape**. The frontend
`AboutDialog` only knows this key set, and a missing key silently empties that field (the
plugin used to return `{name, version, host}`, so the version was wrong, the commit was
always empty and the repository link always the fallback). With one definition here there is
no second place to get it wrong.

## `about_payload_carries_every_key_the_dialog_reads`

The frontend reads `info.version` / `info.commitShort` / `info.dirty` / `info.repoUrl`; a
missing key does not error, it simply shows nothing. That is why the plugin's About dialog
once lacked half a screen of information without anyone noticing.

## `the_git_identity_reaches_the_kernel_crate`

Why this test is required: `build_info` lives in the kernel while `rustc-env` is injected
**per crate**. Previously only the app and plugin build scripts called `git_info::emit`, not
the kernel's, so these four variables were always undefined in the **compilation unit that
reads them**, and the commit was empty in the About dialogs, log session headers and
diagnostic bundles of both the standalone app and the plugin.

The key test only pins the **key names** ("the fields exist"), not the **values** ("the
fields contain something"); that is why the defect survived for so long: the UI reports no
error, it just shows half a screen less.

Why the environment exemption: building from a GitHub source zip has no `.git`;
`git_info::emit` injects empty values by design and `display_version` falls back to the plain
version. In such a build "no commit" is **correct behaviour**, not a defect. CI and local
builds both run inside the repository, so non-empty is asserted by default.
