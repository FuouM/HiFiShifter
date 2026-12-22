# resources.rs

Source: `backend/hifishifter-plugin/src/editor/resources.rs`

Registers the models of the shared library or the bundle; plugin start-up does not copy the model
library.

## `initialize_models`

The intra-op thread limit of each ONNX session is 2 and not 4. The plugin process also has host
threads, a preparation pool and the audio thread; two threads per session already saturate the CPU
fallback section of DirectML, and four only compete with the host for cores and push the process
thread count up. `HIFISHIFTER_ORT_THREADS` raises it temporarily when troubleshooting (see
`host_threads`).

The origin description comes from the kernel (source, directory, version, freshly published): App
and plugin log lines must look the same, otherwise "where did the model come from" must be read in
two places every time.

## `module_path`

Why not `std::env::current_exe`: the plugin runs in the host process, so that is the host's path.
Why not `/proc/self/maps`: it exists only on Linux, while `dladdr` exists on both Unix platforms.

It is public because the module entry lives in the format shell crates (`hifishifter-vst3` /
`hifishifter-clap`), resource root registration happens in the shell initialization sequence, and
the shell needs the fact of where it is.

## `model_directory`

It no longer composes `Contents/Resources` itself. There is exactly one implementation of the
resource root, `hifishifter_plugin_core::resource_root`, which resolves by module form: for VST3
`Contents/Resources`, for CLAP the sibling `<stem>-resources`. This place once hard-coded the VST3
layout, so a CLAP instance never found `models.json` (the log had a single "model unavailable" line
and pitch analysis and the vocoder silently degraded). There should be only one answer to the
layout.

## `frontend_directory`

The `HIFISHIFTER_PLUGIN_EDITOR_ASSETS` override: during development the frontend build is in
`frontend/dist`, independent of the bundle location. The variable accepts absolute paths only: a
relative path changes with the host CWD, the classic cause of "opens on the dev machine, blank page
on the user machine". The override logic is in `resource_root::editor_override`, one copy for both
formats.
