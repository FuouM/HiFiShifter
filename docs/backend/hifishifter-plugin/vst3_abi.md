# vst3_abi.rs

Source: `backend/hifishifter-plugin/src/vst3_abi.rs`

The VST3 ABI **vocabulary**: types, result codes, TUID layout and the `FUnknown` vtable
prefix.

## Why the VST3 ABI vocabulary lives in the shared implementation layer

REAPER's native extension (`host/reaper/`), the `setDirty` bridge of `IComponentHandler2`
(`editor/routing.rs`) and the query of `IRunLoop` from `IPlugFrame` on Linux
(`editor/gui/linux.rs`) are all **shared-layer code** consuming the VST3 COM surface. These
host capabilities are exposed only through VST3 (see "native host editing exists only in
VST3" in `docs/host-extension-boundary.md`), and the dependency direction (format shell to
shared layer) means the shell cannot implement this vocabulary. So this is the only place
where VST3 ABI may appear in the shared layer:

- Only "types + constants + pure functions" are allowed; anything with state, a factory or a
  lifetime belongs to the `hifishifter-vst3` shell crate (factory, component, processor,
  `IPlugView`, `IConnectionPoint`, module entry).
- Criterion: this module references no item of `runtime` / `render` / `editor` and holds no
  `static` state.

Visibility: everything is `pub`. The shared layer uses it internally, and the
`hifishifter-vst3` shell uses it too (when the shell converts COM pointers from the host into
shared-layer calls, both ends speak the same byte layout; three copies of `UnknownVtbl` were
once defined separately and this module is the single one they merged into).

## `uid_guid`

Builds a TUID from the four 32-bit words of `DECLARE_CLASS_IID` (Windows VST3 layout). This is
a measured result, not an inference: on Windows `fplatform.h` of the VST3 SDK defines
`COM_COMPATIBLE` as 1, and its `INLINE_UID` expansion equals the standard GUID memory layout:
word 1 little-endian, word 2 split into two little-endian u16, words 3 and 4 big-endian. The
evidence: the bytes REAPER sent when requesting `IPluginFactory2`,
`50B607004BF20B4CA464EDB9F00B2ABB`, are exactly the GUID layout of
`{0007B650-F24B-4C0B-A464-EDB9F00B2ABB}`.

## `uid_be`

The layout with `COM_COMPATIBLE=0`: every word expanded big-endian. Why it is not a "spare"
but "the main layout of the other half of the platforms": VST3 on Linux / macOS compares IIDs
by it (see [`platform_iid`]). Before, it was only used by `iid_matches` to "receive", never to
"send".

## `platform_iid`

The IID bytes sent to the host follow the platform's `COM_COMPATIBLE`.

Why it must be per platform instead of "send both": `queryInterface` compares **byte by
byte**, and `INLINE_UID` (`pluginterfaces/base/funknown.h:36-60`) expands into two layouts
depending on `COM_COMPATIBLE`:

- Windows (`fplatform.h:78`, `COM_COMPATIBLE 1`): COM/GUID layout, i.e. `uid_guid`.
- Linux / macOS (`fplatform.h:158` / `:226`, `COM_COMPATIBLE 0`): **every word big-endian**,
  i.e. `uid_be`.

All plug-in-to-host queries used to send `uid_guid`. The host constants do not contain that
string at all, so it **never hit once**, and the failure shape is "return a null pointer":
no crash, no error, just one line `available=false`. Measured (Linux REAPER):
`IReaperHostApplication` not obtainable means ARA cannot claim host items;
`IHostApplication` not obtainable breaks editor and processor; `IComponentHandler2` not
obtainable means the project is never marked dirty. Evidence: in the REAPER binary those six
IIDs exist only as the big-endian string, and the handshake probe
`scripts/vst3/unix/host_iid_probe.c` reproduces it stably.

Why `uid_guid` is not forbidden at the type level: class IDs (`PROCESSOR_CID` etc.) are
16-byte identities we made ourselves; the host only stores and returns them verbatim, so both
layouts are self-consistent. They **cannot** follow the platform (already written into user
projects). So only the interface IIDs sent to the host for comparison are constrained here.

## `alternate_iid`

The same IID in the other layout, used **only** as a fallback for "the host may be forwarded by
someone else". Why it is kept: Wine, CrossOver and wrapper processes forwarding VST3 calls may
compare IIDs by their own layout. `NativeHost::from_context` therefore tries the other layout
once more and logs loudly on a hit; that situation must be visible and not masked by "it works
anyway".

## `iid_matches`

Accepts both the GUID layout and the per-word big-endian layout: on Windows the former was
measured, but a different host build could produce the latter. Accepting both avoids judging
"ABI incompatible" because of a guessed byte order; for the probe the extra accepted false
match has no practical risk.

## `UnknownVtbl`

Why it lives here and not in each interface file: `editor/connection.rs`, `editor/view.rs` and
`editor/gui/linux.rs` each once defined an identical struct; three look-alike definitions are
a breeding ground for divergence (whoever adds a field first forces manual sync of the other
two). They are merged now: all code that operates on foreign COM objects through the vtable
prefix refers to this one.
