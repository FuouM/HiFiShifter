# dml_adapters.rs

Source: `backend/hifishifter-kernel/src/dml_adapters.rs`

DXGI GPU adapter enumeration for DirectML.

## `DmlAdapterInfo::stable_key`

Why `device_id` must not be persisted: it is the DXGI adapter index of **this process**, and
on a hybrid-GPU laptop it changes from process to process. Measured within the same minute,
the standalone app process enumerated `RTX 3050 = 1 / Intel UHD = 0`, while the VEGAS plugin
process enumerated `RTX 3050 = 0 / Intel UHD = 1`. A persisted `1` was then the discrete GPU
in the app and the integrated GPU in the plugin: one setting, two different pieces of
hardware. The PCI identity does not change with enumeration order, so that is what to store.

The test `the_stable_key_ignores_the_dxgi_index` pins this: persisting the index made "the
same setting" point at two different cards in the two processes. DirectML that finished in
420 ms in the app landed on the integrated GPU in the plugin, the 47.6 s smoke-test probe did
not return within 10 s, and the whole DirectML path was disabled.
