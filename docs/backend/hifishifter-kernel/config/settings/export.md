# config/settings/export.rs

Source: `backend/hifishifter-kernel/src/config/settings/export.rs`

## `ExportSettings`

Remembers the output directory and file name settings of the different export types in the
export window. Newly added format / encoding fields follow this file's convention of storing
enum values as strings (such as `"wav"`, `"tpdf"`), parsed leniently by `from_name` in
`crate::encode`; invalid values fall back to the default so a hand edit cannot break the whole
load.
