# no_tauri_in_dependency_tree.rs

Source: `backend/hifishifter-plugin/tests/no_tauri_in_dependency_tree.rs`

Phase-two architecture guard: the plug-in does not pull in Tauri / wry / the app / cpal; the
native WebView2 embedding of the original GUI is allowed.

## Why a test and not human review

The constraint can be broken unintentionally by later moves (a module doing
`use backend_lib::...` for convenience), and the symptom only shows up inside a DAW, when the
plug-in has already initialized a standalone app event loop or device. The phase-two native
WebView2 is an intentional exception.

The technique is `cargo tree`: the plug-in dependency graph forbids tauri / wry / the app
itself / cpal, and the native `webview2-com` is not in the ban list.

## Why not `cargo metadata`

It lists the **members of the whole workspace**, not the dependency graph of one package, so
the app itself necessarily appears in it and the criterion would be negated by its own tool.
This was hit in practice.

## The package list

All plug-in crates in the current workspace that must guard their dependency tree. Why a list
and not one hard-coded `-p`: every new format crate that is forgotten in this guard gets a
blank zone where "the app runtime may be pulled in".

## The `--all-features` variant

`--edges normal` only covers dependency edges of the default features: an optional dependency
pulled in under a non-default feature is invisible to the test. An `--all-features` variant
pins that door too.
