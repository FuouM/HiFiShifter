# model_store.rs

Source: `backend/hifishifter-kernel/src/model_store.rs`

Shared model store: lets the standalone App, the VST3 plugin and the CLAP plugin share one set
of model files.

## Why it exists

Every form has its own bundle: the App reads from `resource_dir()/models`, plugins read from
`Contents/Resources/models`. If every bundle carried the full weights, installing App + VST3 +
CLAP on one machine would give three identical copies. The unified installer puts the weights
into one shared store and every form keeps only `models.json` and reads from there.

## Design

Models have a shared store that all forms prefer; when it does not exist they fall back to their
own bundle. The merged Windows installer, the unified macOS pkg and the three-in-one Linux
tar.gz each write the weights once; the portable builds (manually copied ZIP / AppImage) can
still carry complete weights and do not depend on an external directory.

Resolution order: `HIFISHIFTER_MODELS_DIR` > user-supplied dir (`models-user`, per-file
override) > shared store candidates > bundle.

## Why a versioned directory

When the models change they must be rebuilt, otherwise new code would read old weights, an
error that does not raise anything and only quietly degrades inference. The version is derived
from the content (see `scripts/setup/fetch-models.py --write-manifest`), so it changes whenever
the models change and needs no manual upkeep.

## Where the shared store lives

Windows: the `%PROGRAMDATA%` HiFiShifter directory (written exclusively by the installer).
macOS: the HiFiShifter folder under `/Library/Application Support` (written by the unified
pkg). Linux defaults to `$XDG_DATA_HOME/HiFiShifter` (user-level three-in-one package), and a
system install also tries `/usr/local/share/HiFiShifter` and `/usr/share/HiFiShifter`. The
candidate order is in `app_paths::shared_data_dirs`.

## Who writes the shared store at runtime

Only the Windows standalone App builds the store from its own bundle when it is missing (a
same-volume hard link, zero extra bytes). On macOS/Linux the store is written by the installer
and is read-only at runtime; the portable builds use the bundle directly and never write any
model into user directories or `/Library`.

## `USER_MODELS_SUBDIR`

The shared store and the bundle are both validated by the manifest (version + byte size), which
is an integrity gate for installed models: a user replacing the weights with their own
necessarily fails it, and with no explanation (it silently falls back to the bundle).
`HIFISHIFTER_MODELS_DIR` is a whole-tree override for CI and troubleshooting, and editing
environment variables is unrealistic for ordinary users. `models-user` is the official entry
for "people who want to swap models": whichever piece is placed in the directory overrides that
piece (`fcpe/fcpe.onnx`, `nsf_hifigan/pc_nsf_hifigan.onnx`, `hnsep/hnsep.onnx`, `GAME/`), and
missing pieces are provided by the shared store / bundle. The only validation is "the file
exists"; the correctness of user weights is the user's responsibility (a load failure is
reported truthfully in the log and in the UI).

## `shared_store_dirs`

Different installers write to different places: the merged Windows installer writes under
`%PROGRAMDATA%` (HiFiShifter), the unified macOS pkg under `/Library/Application Support`, and
the Linux unified package by default under `$XDG_DATA_HOME/HiFiShifter`, with system installs
possibly using `/usr/local/share/HiFiShifter`. At runtime each must be tried; one location
cannot be assumed.

## `survey_models`

It must be able to skip registering: the registry is process-wide write-once (`OnceLock`, first
come first served, no overwrite). Production resolves once per process, so registering is fine;
tests, however, repeatedly resolve fake temp directories within one process. Once registered,
later tests in the same process that look for the real model at the default location would be
dragged onto the fake directory. That always reproduced on a development machine with real
weights; CI has no weights and the digest test is skipped, which is why it stayed hidden.
