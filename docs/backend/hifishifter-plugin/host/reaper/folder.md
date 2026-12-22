# folder.rs

Source: `backend/hifishifter-plugin/src/host/reaper/folder.rs`

Read-only reconstruction of REAPER track groups (folders) from the host track list.

## Why ARA has no folder concept

ARA `ARARegionSequence`s have no parent/child edges (see `hifishifter_ara::mapping`), so folder
semantics cannot be expressed in ARA. A REAPER folder is not a separate object either: it is
encoded by `I_FOLDERDEPTH` on each track. The bridge can therefore only live in the host
manifest layer: read the real track list, rebuild parent/child links, and hand the result to the
timeline as a parameter root (not as audio routing, see `editor::workspace`).

## Read-only, never write

`ReorderSelectedTracks` takes no project argument and operates on the global/current project
selection (verified on a real host), so the plugin never writes host track structure. The module
uses only audited read entry points: `CountTracks`, `GetTrack`, `GetMediaTrackInfo_Value`,
`GetSetMediaTrackInfo_String` (`setNewValue=false`), `ValidatePtr2`,
`GetProjectStateChangeCount`.

The boundary is enforced by types, not only by convention: `FolderApi` holds just those six
read-only function pointers and has no write entry. Writing track structure would first require
adding a field to the struct, which is an explicit code change rather than an oversight.

## `I_FOLDERDEPTH` semantics (only what is confirmed)

The value is the depth change after this track:

- `0`: ordinary track.
- `1`: this track is a folder parent; following tracks are one level deeper until closed.
- `-1`: this track is the last one of its folder (closes one level).
- `-2` / `-3` ...: closes several levels at once (the last inner track whose parent is also the
  last of the outer folder).

Nested folders are expressed by repeated `1` / `-1`; the depth stack handles them naturally.

**Positive values above 1 are always rejected.** Without a real REAPER to compare against the
meaning cannot be confirmed, and a wrong guess yields a wrong parent/child tree. A wrong
parameter root would mix the parameter edits of two tracks, which is much worse than "this
project does not map folders for now". On error the caller falls back to showing only the FX's
own track, exactly as before this change.

Open item: to relax this rule, first sample a real REAPER and confirm in what structure
`I_FOLDERDEPTH > 1` appears. Do not extrapolate by symmetry: the meaning of `-2` is backed by
official documentation, `+2` is not. The criterion for relaxing is a measured sample, not
reasoning.

## `NativeHost::track_folder_depth`

Reads `I_FOLDERDEPTH` of a single track. Rebuilding the folder tree needs every track, but "is
the track hosting this FX a folder parent" needs only this one value. Enumerating the whole
project just to give the user an accurate hint is out of proportion in cost and error surface
(see `render::extension::HostAudioState`).

When the value cannot be read the function returns `Err`; the caller must keep "unknown" and
must not treat it as `false`, which would show the user a possibly wrong hint ("you did not
attach to the wrong track").
