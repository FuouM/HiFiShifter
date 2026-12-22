# clap_layout.rs

Source: `backend/hifishifter-clap/tests/clap_layout.rs`

Native ABI oracle for the hand-written `#[repr(C)]` declarations of CLAP 1.1.9.

## Why it must exist

The Rust declarations and `scripts/clap/probe.c` are two copies of the same assumption. If both are
wrong in the same way (an extra field, a missing wrapper, a `bool` read as `i32`), the black-box probe
still `dlopen`s successfully and `process` still passes through, while the structures that a **real
host** passes by the official header layout are misread as a whole. The only way to break this loop is
to let the pinned SDK header compute size / align / offset itself and compare item by item with Rust's
`size_of` / `align_of` / `offset_of!`.

## Why an integration test and not a build script

The layout criterion belongs to the acceptance of "can the artifact be loaded by the host", at the same
level as `clap_exports.rs`; a build script cannot read back the `offset_of!` of Rust types.

## Environment

`HIFISHIFTER_CLAP_SDK_DIR` is provided by `Set-SdkEnvironment` in `scripts/env/sdk-env.ps1`; the native
compiler is `cl.exe` on Windows and `cc` on Unix (the CLAP workflow has both installed). A missing SDK
is a **hard failure**, never a silent skip: "green because it never ran" is more dangerous than not
running.

## Function-pointer fields

Why function pointers can be compared by offset only: all CLAP function pointers have ordinary
data-pointer width, and `Option<unsafe extern "C" fn>` is guaranteed in Rust to have the same size and
alignment as `*const c_void` (null-pointer niche). The oracle's `FIELD_LAYOUT` takes the native field
address with `offsetof`, so only "where the slot is, and the total size/alignment" needs verifying, not
a per-type name mapping.

## GUI table

The GUI table is not returned to the host at present, but as soon as someone enables
`get_extension("clap.gui")`, a misplaced function pointer would make the host jump into unrelated
code. The layout is pinned ahead of time so "not wired" does not become "not verified".
