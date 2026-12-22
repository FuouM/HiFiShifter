# config/settings/file_browser.rs

Source: `backend/hifishifter-kernel/src/config/settings/file_browser.rs`

## `FileBrowserViewSettings` and `FolderImportSettings`

Fields correspond one to one to `features/fileBrowser/fileBrowserViewOptions.ts` and
`features/fileBrowser/folderImportOptions.ts` (same names after camelCase serialization).
Validity is enforced by the frontend's `normalizeFileBrowserViewOptions` /
`normalizeFolderImportOptions`; the backend only stores them, otherwise "which values are
supported" would be written twice, the reason explained at `param_axis_units`.

`FolderImportSettings::default` is hand-written and not derived: a derived one would give
`mode` an empty string and `create_folder_tracks` a `false`, inconsistent with the frontend
defaults, and for an old user upgrading without this entry the backend default would mean
"layout unknown, no track groups". The default mode matches
`DEFAULT_FOLDER_IMPORT_OPTIONS.mode` in the frontend: it is the only mode where
`createFolderTracks` takes effect, so the defaults must be self-consistent.
