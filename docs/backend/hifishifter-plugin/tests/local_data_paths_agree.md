# local_data_paths_agree.rs

Source: `backend/hifishifter-plugin/tests/local_data_paths_agree.rs`

Local data directory guard: the CLAP shell and the kernel must compute the **same** user data
root.

## Why this test exists

The CLAP shell deliberately does not depend on the inference kernel (dependency-graph guard,
see `no_tauri_in_dependency_tree.rs`), so it carries a path resolution with the same rules in
`hifishifter_plugin_core::local_data`. Once the two implementations drift, the symptom is
**two product directories**: the WebView2 profile, logs and the plug-in scratchpad scatter
across two places, deleting one only cleans half, and nothing reports an error.

Criterion: on the same machine the two functions must be exactly equal (including the
temporary-directory fallback when the environment variable is absent).
