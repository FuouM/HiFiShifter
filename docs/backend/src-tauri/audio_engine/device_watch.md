# device_watch.rs

Source: `backend/src-tauri/src/audio_engine/device_watch.rs`

Default output device watcher. It queries the system default output every 500 ms; a new identity
must be seen twice in a row before the worker is notified, which avoids USB / HDMI enumeration
transients. After receiving the command the worker queries cpal itself, so no platform handle
travels through the command channel.

## Known limitation (Linux)

The Linux backend of cpal 0.18 is ALSA only (no pulse / pipewire feature), and
`default_output_device()` points at ALSA's `default` device. Most PipeWire / PulseAudio desktops
bridge it to the user's chosen default sink, but on machines with hand-configured ALSA or a
missing bridge, "change the default output in the system" does not necessarily follow; ALSA's
default must be pointed at the target sink at the system level. This is a **platform capability
limit**, not a problem with this module's criterion: the criterion (identity comparison plus
debounce) is identical on both platforms.

## `rescale_position_frames`

Why a function: a device switch recomputes frame counts for the new sample rate. Written inline
in the switch logic, the arithmetic could only be verified by unplugging a device. Extracted, the
44.1k<->48k, zero-position and overflow cases all have value-level assertions.

Timeline playback's `base` is always 0, so the returned `base` is 0 too; both components are kept
to match the engine's `(base + position)` convention exactly, avoiding a third algorithm.

## `DeviceDebounce`

Pure logic: it touches neither threads nor devices, so each state can be unit-tested. The rule is
the same as the old implementation (notify after two consecutive equal observations), but the
baseline is now **injected from outside**: the old implementation let the watcher treat its first
observation as the baseline, while the worker might have built its stream on a different device.
Once the two baselines differ, a real switch is judged "unchanged" and missed forever.
