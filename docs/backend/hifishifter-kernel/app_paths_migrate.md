# app_paths_migrate.rs

Source: `backend/hifishifter-kernel/src/app_paths_migrate.rs`

One-time migration from the historical layout to the v2 layout.

## Why migration is done explicitly instead of "compatible in place"

The old layout kept data under `%APPDATA%\com.arounder.hifishifter\HiFiShifter` (settings)
and `%LOCALAPPDATA%\com.arounder.hifishifter\hifishifter` (cache + local data). Staying
compatible with the old paths forever would make **every new user** pay for that history too:
a reverse-domain string in the directory forever. Move once, leave a marker, and from then on
all code only needs to know one set of paths.

## Why "never merge"

The result of merging same-kind files of two directories is unpredictable: which one
overwrites which, whether a setting is new or old, which side's PCM is the orphan. None of
these has a correct answer, and **a wrong guess means losing user data**. So whenever old and
new both exist, leave both untouched and log one warning: the user still sees "settings are
back to default", but nothing was silently lost.

## Why rename first

A same-volume rename is atomic and instant (a 152 MB PCM cache also takes 0 seconds). A
file-by-file copy is only the degraded path for cross-volume moves or files in use.

## Why an atomic lock

The app and the plugin may start **at the same time** (the user opens the plugin in a DAW
while the app is running). Two processes moving the same directory at once fail halfway at
best and leave both incomplete at worst. The lock uses the atomicity of `create_dir`; the side
that loses waits for the other to write the marker and then treats the migration as done.
