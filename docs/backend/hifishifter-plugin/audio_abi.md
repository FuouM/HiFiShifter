# audio_abi.rs

Source: `backend/hifishifter-plugin/src/audio_abi.rs`

VST3 audio buffer and time-context ABI, contracted by native layout tests against the pinned SDK.

## `PROCESS_CONTEXT_PLAYING`

Why it exists: "the host is playing" and "the host gave a project position" are two different things.
The latter (`projectTimeSamples`, marked always valid by the SDK) only says the path exists, while the
former decides whether anything arrives after recording is pressed. The panel uses it to explain why
"recording was pressed but there is no sound". The value comes from `StatesAndFlags::kPlaying = 1 << 1`
in SDK `ivstprocesscontext.h`.

## `PROCESS_CONTEXT_SYSTEM_TIME_VALID`

Why it is named only now: it used to be a bare `1 << 8` in `transport.rs`. Putting it with the other
state bits leaves `BlockContext::from_vst3` as the only place that decodes the VST3 `state`.

## `ProcessSetup`

Why it lives with the buffer structs: it too is a mirror struct contracted by "the native layout of the
pinned SDK", and the layout baseline (`expected_layout`) enumerates it item by item; putting it in the
VST3 shell would make the layout list of the shared layer reference the shell (a different crate once
the shell is extracted).

## `validate_bus`

Why mono is allowed: a mono vocal track is extremely common, and one channel used to be judged
`UnsupportedFormat`, so `process` returned failure and the host silently bypassed the plugin. Internal
rendering is still stereo (`PlaybackSnapshot` always holds left and right); mono is only a degradation of
the output side, see `copy_block` in `render::snapshot`.

Why more than 2 channels are no longer rejected: 5.1 / 7.1 / any surround bus used to be
`UnsupportedFormat` and `setBusArrangements` returned `kResultFalse` with it; most hosts then eject the
plugin from the slot (the user sees "the plugin disappeared" with no message). The right degradation is
to accept the layout, process the first two channels and keep the rest silent but present. The cap of 64
only keeps the silence-mask shift in the legal range (`1u64 << 64` is UB).

## `block_from_vst3`

Why translation lives in this file: reading the plane pointer array, judging in-place and copying the
input bus header are all VST3 ABI knowledge (the field layout of `AudioBusBuffers`, `inputs` / `outputs`
possibly pointing at the same struct). `render::extension` deliberately does not know them, so render
decisions can be reused and unit-tested without touching the host ABI.

Why raw pointers only: the `AudioBlock` produced borrows the host buffers, while the caller reads other
fields of the same `ProcessData` (process mode, project position) during its lifetime. Forming a
`&mut ProcessData` here would turn that read into an aliasing borrow; these fields are read-only host
data, and reading field by field through raw pointers reflects "only the buffers are borrowed".

Returns `None` in two cases: no output bus (`num_outputs == 0`) or an empty block (`num_samples == 0`);
callers treat both as "do nothing, return success".

Why in-place looks at "the same bus struct" and not "the same memory": `silence_flags` is written in the
bus struct. When the host uses one `AudioBusBuffers` as both input and output, the "all silent" we write
for our output would be read by our own capture in the next block as "the host gave no input". The mask
is an optional hint, so omitting it costs nothing there.

## `output_bus`

Exposed separately because `block_from_vst3` uses it to assemble the whole block description, and call
sites that care only about output planes (layered copy, seam de-click tests) use it too, so they do not
each restate where the pointer array is and where the silence mask is written back.

## `clear_outputs`

The discipline "zero + write the silence mask + do not write the mask when in-place" used to live only on
VST3 fields, and another format would have to copy it. It is now implemented once in
`AudioBlock::clear_output` (see `crate::audio_block`).

## `silence_mask`

Why a function: `(1u64 << n) - 1` overflows the shift at `n == 64`: debug builds panic and release builds
mask `1u64 << 64` to 0, so the mask becomes all zero (meaning "no channel silent"). Buses now accept any
channel count (see `validate_bus`), so 64 channels is not theoretical.

## `silence_non_f32_output`

Why silence plus OK and not failure: `validate` judges non-32-bit-float as `UnsupportedFormat`, `process`
returns non-OK, and most hosts then kick the plugin out of the whole chain (the user sees "the plugin
disappeared" and has no log to look at). We really cannot read f64 planes (`copy_block` dereferences only
as `f32`), so the right degradation is: do not read, write zeros at the actual width, return OK; the host
gets silence but the plugin stays present, diagnosable and recoverable. Real 64-bit processing is a
separate phase. It returns false when the problem is not the sample width (`symbolic_sample_size == 0`),
so the caller keeps the original failure report; multi-bus shape problems are not covered by this
degradation.

## `capture_input`

Why it lives in this file and not in `capture/`: reading the input bus is VST3 ABI knowledge: the field
layout of `AudioBusBuffers`, the bit order of `silence_flags`, inactive planes may be null.
`capture::capture` deliberately does not know these (it faces only `InputBlock`), so capture logic can be
unit-tested without touching the host ABI.

Why `silence_flags` is ignored: the SDK text says the bit set "means every sample is 0" and that the
buffer must still point to valid memory when it is set; it is an optional hint to save the plugin work
("This flag is optional. A host is free to support it or not."). This function used to treat a set bit as
"this channel has no input" (`planes[channel] = None`), at the price of capture writing zeros and
passthrough writing zeros: a host that treats the bit as "uninitialized / don't care" would make the
plugin record and output pure silence while it keeps feeding audio. Reading samples is always correct
(the host guarantees readability) and skipping only saves one copy; trading "possibly all mute" for one
copy is not worth it.

## `abi_layout_entries`

Why a function: it is the single source of the cross-platform layout baseline. On Windows x86_64 the MSVC
oracle (`layout_tests`) cross-checks it against the real SDK structs; on other platforms (Linux, macOS,
aarch64) it is compared item by item with the committed JSON baseline. Layout assertions used to be
blocked entirely by `cfg(target_os = "windows", target_arch = "x86_64")`, so field drift of hand-written
`#[repr(C)]` structs on Linux/macOS was not guarded at all. These structs contain only
i32/i64/u32/u64/f64/pointers and no C `long`, so 64-bit LP64/LLP64 platforms have the same layout and can
share one baseline.

## `abi_baseline`

Why it exists and not only the MSVC oracle: the oracle runs only on Windows x86_64; once the hand-written
ABI drifts on Linux/macOS no assertion in CI fails until users hit memory corruption on those platforms.
The JSON baseline fixes the layout already verified so every platform can guard it.

## `ORACLE_ENV_HELP`

The oracle needs two things that a plain `cargo test` shell lacks. Why a hard failure and not a skip: the
oracle is the only source of truth for the hand-written ABI; silently skipping when the environment is
incomplete means "green because it did not run", the same class of error as `check-ffi-guards.py` once
being "a gate that always passes".
