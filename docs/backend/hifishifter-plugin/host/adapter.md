# adapter.rs

Source: `backend/hifishifter-plugin/src/host/adapter.rs`

Edit-backend selection: if the host provides a native extension it is used, otherwise the choice is
between ARA-only and Capture depending on whether ARA is bound.

## Why an explicit selector

"No native extension" used to be a bare `None`, and call sites everywhere did
`is_some_and(...)`, so "who is the backend" had no single answer. The enum folds the current
backend into one value that all capability and identity decisions ask.

## Why two orthogonal dimensions

"Did the host give a native extension" and "did the host bind this instance to ARA" are different
questions; together they give three shapes:

| Native extension | ARA binding | Backend |
| --- | --- | --- |
| yes | (any) | `HostBackend::Native` |
| no | yes | `HostBackend::AraOnly` |
| no | no | `HostBackend::Capture` |

The only difference between the second and third rows is where clip geometry comes from: ARA hands
us region geometry, Capture gives no clips at all. Merging them into "no native extension" would
make the two indistinguishable although their user-visible behaviour differs (one has a full
timeline, the other must record first).

## Why REAPER is not named here

This module belongs to the **generic layer** (outside `host/reaper/`). It only describes backend
kinds; which host it is comes from the `NativeHost` implementation. REAPER-specific types, APIs and
key names are sealed inside `host/reaper/`; the generic layer knows only `HostKind` and capability
bits.

## `HostBackend::from_native`

Why it still falls back to `AraOnly` rather than `Capture`: it is called during `initialize`, while
the ARA binding window is still open (binding may happen before `setActive`). Asserting "no ARA" at
that moment would be early; most ARA hosts bind exactly during that time. The real Capture decision
is made by `ExtensionOwner::host_backend` after the window closes.

## `HostBackend::native`

An escape hatch kept for host-specific write-back / split / import paths that need the concrete
type and cannot be expressed through capability bits only. Callers must check the capability bit
first; the type system can only offer it this way.

## Tests

The three backends' capabilities must differ. The easiest mistake is to give Capture and ARA-only
the same capability set (copying from `ara_only()`), which would reduce `HostKind` to decoration:
the frontend would read `clipGeometry: true` and render a host geometry that does not exist.
