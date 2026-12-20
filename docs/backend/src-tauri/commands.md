# commands.rs

Source: `backend/src-tauri/src/commands.rs`

Command facade. It keeps module declarations (logic per domain in `commands/*.rs`, command
wrappers in `commands/*_commands.rs`), the `host_link_*` glue that forwards directly to
`crate::link_bridge`, and the exports consumed by `generate_handler!` in `lib.rs`. Command
names are the only external contract.

## `host_link_list`

Host link: opens the **workspace** exported by a host as an editable project.

Why there is no "connection": a workspace is a directory on disk and does not live or die with
the host process. The old command set (`ara_list_instances` / `ara_connect` / `ara_refresh` /
`ara_submit` / `ara_disconnect`) carried a whole lifecycle on top of that: discovery directory,
heartbeat, token, single-client limit. All of that came from pushing file contents through a
named pipe; writing them to files makes it unnecessary.

All of these commands run on the blocking pool: they read and write audio files, which must not
happen on the WebView message pump.
