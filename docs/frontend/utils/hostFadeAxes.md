# hostFadeAxes.ts

Source: `frontend/src/utils/hostFadeAxes.ts`

Host fade axes: the **measured** mapping between the seven shape presets and REAPER `(curvature, S)`.

It is the same table as the Rust-side `backend/hifishifter-kernel/src/fade_axes.rs`, and each side has a test pinning the same set of values (`hostFadeAxes.test.ts` ↔ `fade_axes.rs::preset_table_matches_the_capture`). Changing either side requires changing the other in sync.

## Why it was measured

The official header (`sdk/reaper_plugin_functions.h:2006-2015`) labels the two sets of axes as complementary ranges (`C_FADE*SHAPE`/`D_FADE*DIR` are v7.80 and earlier, `D_FADE*DIR_NEW`/`D_FADE*DIR2_NEW` are v7.81 and later), and notes that 7.81+ determines the shape by the latter two axes — but there is **no** public fade evaluation function, and it does not say which set of coordinates each of the seven presets corresponds to. The raw data is in the kernel-side `tests/fixtures/fade-axis-7.82.json` (REAPER 7.82/x64, 50 samples), and the mapping table has the same origin as the kernel's `hifishifter_kernel::fade_axes`.

The seven points in the table fall on two **orthogonal** axes: 0/1/2/3/4 use only curvature, 5/6 use only S.
