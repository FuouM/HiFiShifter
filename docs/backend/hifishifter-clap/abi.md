# abi.rs

Source: `backend/hifishifter-clap/src/abi.rs`

Minimal ABI declarations of CLAP 1.1.9.

## Why the declarations are hand-written

`ara2-bridge-companion` only checks in the ARA-over-CLAP structures, not the full
`clap_process_t` / `clap_plugin_t`. The declarations replicate the 1.1.9 headers under
`third_party/sdk/clap` field by field. Field order, size and alignment are compared item by item
by `tests/clap_layout.rs` against a native oracle compiled from **the same pinned official
header** (`clap_layout.c` prints JSON). The hand-written declarations and the black-box probe are
two copies of the same assumption; only the native header breaks the blind spot where they
confirm each other.

## No external SDK

The CLAP C library is not linked: CLAP is a header-only ABI and the host loads the plugin through
`clap_entry`.

## `StaticCStr`

Why the `Sync` wrapper is needed: the CLAP descriptor / entry are process-level `static`s and
Rust requires them to be `Sync`. They hold only raw pointers into `.rodata` and function pointers,
which the host only reads by ABI promise.

## `FEATURE_ARA_SUPPORTED`

The ARA capability bit specified by ARACLAP.h: a host that discovers ARA by the finalised protocol
sees it in the descriptor and only then queries the entry for the ARA factory and the instance for
the ARA plugin extension. The REAPER 6.71+ 2022 draft path reads neither this feature nor the
entry-level factory; that path is explicitly refused in this plugin (see `crate::ara`), so the
feature describes "ARA supported under the finalised protocol".

Why there is no `ara:required`: without an ARA host the plugin is still a usable ordinary effect;
`required` would make those hosts refuse to load it.
