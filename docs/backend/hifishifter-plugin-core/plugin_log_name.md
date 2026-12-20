# plugin_log_name.rs

Source: `backend/hifishifter-plugin-core/src/plugin_log_name.rs`

Plugin format plus host name to log file name (pure functions, fully unit-testable).

## Why the name carries both the format and the host

The log directory is shared by the whole product: VST3, CLAP and later formats all write into
it. Splitting files by host only (`plugin-reaper.log`) would squeeze the sessions of two
formats in the same host into one file, rotating each other away, and a reader could not tell
which binary a line came from. Splitting by format only (`plugin-clap.log`) would mix REAPER
and Cubase sessions. Putting both dimensions into the name is the minimal sufficient
description of "which run did this line come from".

The shape is fixed: `plugin-<format>-<host>.log`, for example `plugin-vst3-reaper.log` and
`plugin-clap-reaper.log`. Adding a format only needs a new `set_log_tag` value registered at
the shell entry point, with no change to this module: the format string gets the same safety
filtering as the host name.

## Why the filtering is so strict

Both the format and the host name are external input (the host name comes from
`IHostApplication::getName` / `clap_host_t.name`) and are concatenated directly into a file
name. Any `/`, `\` or `..` that slips through would let the host decide where we write the
file, which is a security problem, not a naming problem. Only ASCII letters, digits and
`._-` are kept and everything else folds to `-`. The result is `None` when it is empty, all
separators, or hits a Windows device name.

## `MAX_SLUG_CHARS`

Maximum length of one stem in characters: enough to recognize studio-one, reaper and cubase
without pushing a path over its limit.

## `RESERVED_NAMES`

Windows device names: even with an extension, `CON.log` and the like are still treated as
devices by the system.

## `host_slug`

Why it is public: a format shell can use it to validate the tag it registers, so that "the
log file name silently becomes `plugin-unknown.log`" is not hidden until runtime.

## `safe_slug`

Falls back to `unknown` when nothing usable exists; an empty or illegal string must never be
concatenated into a file name.

## `log_file_name`

The final log file name: `plugin-<format>-<host>.log`. `format` is the plugin type tag of this
binary (vst3 / clap / a future au ...) and `host` is the host display name. When either is
missing it degrades to `unknown` but never loses a segment or changes shape, so downstream
assumptions about the file name (diagnostic bundle, probe, rotation) always hold.
