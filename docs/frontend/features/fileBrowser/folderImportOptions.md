# folderImportOptions.ts

Source: `frontend/src/features/fileBrowser/folderImportOptions.ts`

Folder-import options: types, defaults and normalization.

## Why a separate file

These three options are consumed in two places — the import options dialog (the user changes them) and the drag-drop landing (reads the last value when executing directly) — and must be persisted to `app_config.json`. Keeping the types and "what a missing field means" here keeps the two places from each interpreting them separately.

## Why `mode` and the two switches are separate fields

They answer two orthogonal questions:

- `mode`: **how files land on tracks** (end to end / one by one / stacked as Takes);
- `recursive`: **what the set of files to import is** (this level only / including subdirectories);
- `createFolderTracks`: whether placement **should reflect the directory structure** (valid only for `across-tracks`).

Merging them into one enum would turn them into 2×3 combined values, one dimension of which is valid for only a third of the values — exactly the kind of enum nobody dares touch half a year later.
