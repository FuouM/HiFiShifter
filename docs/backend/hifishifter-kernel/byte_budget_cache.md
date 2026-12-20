# byte_budget_cache.rs

Source: `backend/hifishifter-kernel/src/byte_budget_cache.rs`

Byte-budgeted LRU cache for PCM data.

## `MOBILE_DEFAULT_BUDGET_BYTES`

Why 160 MB and not "1 GB divided by some factor": the number comes from a **hard mobile
constraint**, not a ratio. iOS limits the resident memory of one app to roughly 1 to 1.5 GB
(device dependent); beyond it jetsam kills the app outright, with no exception and no log, and
the user sees "the app crashed". The PCM cache is only **derived data** in the process, and
next to it live the ORT sessions (hundreds of MB), WebGL textures (tens of MB) and the decoded
project audio. Keeping derived data under 160 MB leaves the rest of the budget for what would
be computed wrongly without caching.

A smaller cache never changes correctness: `ByteBudgetCache` just evicts earlier and entries
are recomputed on demand.

## `DEFAULT_BUDGET_BYTES`

Why a runtime setting and not `cfg(target_os)`: the kernel is device-agnostic (see the crate
docs), and a platform check inside it would force it to guess where it runs even in the plugin
form. The host declares the budget once at startup with `set_default_budget_bytes` and the
kernel only reads it, so the decision "how much memory on mobile" stays in the convergence
layer (`src-tauri/src/platform/`), in one place.
