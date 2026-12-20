# connection.rs

Source: `backend/hifishifter-vst3/src/connection.rs`

Locks the SDK `IConnectionPoint` / `IHostApplication` / `IMessage` ABI. The messages are our own
objects, and the host may put a proxy between the two connection points. This file also reads the
host application name (`IHostApplication::getName`) and decodes it per platform.

## `HostVtbl`

`IHostApplication::createInstance`. Why it is kept but no longer called: this repository now
brings its own `IMessage` (see `ConnectionState::send`). The host factory is optional, and when
the host answers `kNotImplemented` the whole editor route would fail silently. The slot stays so
that the table remains a complete ABI mirror of `IHostApplication`; without it, the next person
adding a field would have to recount the offsets.

## `host_application_name`

Reads back the host application name (`None` when not recognized). Why it forwards to the shared
layer: the `IHostApplication::getName` reading is a process-level fact, and the ARA binding path
(`render/extension/binding.rs` in the shared layer) reads it too. Storage and the evidence chain
live in `hifishifter_plugin::host_identity`; this shell only writes the value when the handshake
succeeds.

## `record_host_name`

A host name cannot be had by asking once: wrapper processes (sfvstwrap / fruity-wrapper) pose as
the host, and Cubase only gives `unknown` during load. The real decision is in `host_identity`,
which takes the first recognizable item of an evidence chain (environment variable / ARA name /
process image / ancestor chain / VST3 name).

The orchestration (collect -> resolve -> register -> switch log) exists only once, as
`host_identity::resolve_and_record` in the shared layer; the repeated-call idempotence (Cubase's
late name) is pinned there too. This shell only appends the VST3-specific evidence (the
`IHostApplication::getName` reading) to the process evidence. CLAP has no such interface and uses
the convenience entry without the extra evidence.

## `HostNameBuffer`

The buffer that receives the `IHostApplication::getName` result. Why the type changes with the
platform: VST3 `String128` is not one encoding. In the SDK headers it is `char16[128]` (UTF-16)
when `SMTG_OS_WINDOWS` is set and `char[128]` (UTF-8) otherwise. Decoding a Linux buffer as
UTF-16 gives garbage, `from_utf16` fails, the host name is forever `unknown`, and the log file
name stays at `plugin-<format>-unknown.log`. That was the user report "logs are not sorted by host
name": the code had only ever been run on Windows.

Why 256 bytes: how many bytes the host writes is defined by its own `String128`, not by our
decoding. Windows is 128 UTF-16 units (256 bytes), Unix is 128 bytes. A buffer larger than both
cannot be overrun by "the other side uses the other encoding", which would be a stack overflow
that shows up in an ARA host as a vague `ARA Error`. The buffer used to be 128 bytes and hit
exactly this.

## `empty_host_name_buffer`

A zeroed `String128` buffer. Why a function: the buffer length is part of the type (128 UTF-16
units on Windows, 256 bytes on Unix) and the `N` of `[0; N]` must follow the platform. Written in
one place, a length change on one side makes the compiler point here instead of silently breaking
one platform's build (which is what happened: the Windows side had `[0; 256]`, which cannot
compile against `[u16; 128]`).

## `decode_string128`

`String128` to `String`; an empty string or invalid encoding returns `None`. Why it is separate:
the host name is pure diagnostics and must never affect loading because one read failed; keeping
"how to interpret the buffer" separate lets the boundary be unit tested without a real host
interface.

Why two encodings on Unix: `String128` is `char[128]` (UTF-8) on Unix, but hosts do not always
comply. REAPER on Linux was measured writing UTF-16LE ("REAPER" as `R\0E\0A\0P\0E\0R\0`).
Decoding only as UTF-8 stops at the first NUL and yields "R", so the host name is forever
`unknown` and the log file name stays at `plugin-<format>-unknown.log`; the symptom is identical
to "never got the host name", which is why it hid so long.

## `looks_like_utf16le`

Whether the buffer was written as UTF-16LE. There is one criterion: the second byte is 0. The
UTF-16LE form of an ASCII name is always `R\0E\0...`, while the second byte of a UTF-8 name cannot
be 0 (an empty name aside, which gives an empty string either way). A single-character UTF-8 name
("X") also matches but both decodings give "X".

## `host_name_tests`

- `host_name` is read only: the test does not write the process-level static `HOST_NAME`.
- `String128` decodes per the real platform encoding. Decoding as UTF-16 on Linux would give
  garbage, a host name forever `unknown` and a log file forever called `plugin-unknown.log`: a
  silent defect where nothing breaks but diagnostics are useless.
- A buffer of 128 `'A'` characters is used instead of a two-element literal because
  `HostNameBuffer` is `[u16; 128]` on Windows and the length is part of the type; the same trap as
  the Unix test, mirrored. Likewise the invalid-UTF-8 case does not use the `&[0xFF, 0xFE, 0]`
  literal because `HostNameBuffer` is `[u8; 256]` on Unix and a three-element literal does not
  compile on Linux (the test had only ever run on Windows).

## `ConnectionState::initialize`

The host provides the message object; a Rust `Arc` raw pointer must not be used as a cross-proxy
protocol. Why no `queryInterface` any more: in the VST3 contract of `initialize
(IHostApplication*)` the argument is the host application interface. Taking an owning reference
by QI used to tie "can the editor connect to the processor" to the byte layout of an IID; one
wrong byte killed the host name and the whole message channel together, and the user saw only
"FX editor not connected to its processor yet" for every command. A direct `addRef` is enough: it
touches only the first three `FUnknown` slots and has nothing to do with any IID.

## `ConnectionState::record_host_name`

Reads the host application name once (`IHostApplication::getName`). Why the caller triggers it on
the healthy path: host calls during `initialize` may re-enter and shut the component down (see the
re-entrancy test of `component_initialize`). A name read is an extra host call and must not happen
on the path that has already been re-entrantly shut down; at that point the component is
rejecting initialization and any extra host interaction is pointless.

## `ConnectionState::host_raw`

The host application interface held by this component (`IHostApplication*`). Why it can be rebound
on `setActive`: `NativeHost::from_context` needs only an `FUnknown*` to QI
`IReaperHostApplication`. The `IHostApplication` reference obtained at initialization stays valid
for the component lifetime; if the host calls `setActive` on another thread, rebuilding the
adapter from the same reference corrects the thread affinity to the actual model thread.

## `ConnectionState::send`

Calls the host with no internal lock held; `notify` can synchronously re-enter another connection
and request a reply.

Why the message object is allocated by us: `IMessage` is only 6 slots (3 of `FUnknown` plus its
own 3). The specification recommends that the plugin ask `IHostApplication::createInstance` for
it, but that is not a protocol requirement. Measured hosts fall into two kinds: those that
implement a message factory (REAPER) and those that only answer `kNotImplemented`. The latter make
this handshake fail silently, and the handshake is the only source of identity between editor and
processor; the failure shows as an empty UI with every command answering "FX editor not connected
to its processor yet". Bringing our own message object turns "does the host implement an optional
factory" into "not needed".

Log level of the missing-peer line: it is the first scene of "why the editor did not connect".
Logging is graded by meaning: a real fault is written as warn and routine lifecycle as info;
without that, "host did not connect" and "host rejected the message" look identical in the user
log.

## `OwnedMessage`

Our own `Vst::IMessage` (`FUnknown` + `getMessageID` / `setMessageID` / `getAttributes`).

Why the reference count starts at 1: `send` is the only initial holder; it hands the raw pointer to
`notify` and releases its own reference right after the call returns. A host that wants to keep it
longer must `addRef` first per the COM rules, which is also why it must be a heap object and not a
stack temporary.

Why the id is `*const c_char` and not `String`: both message ids are compile-time constants
(`HiFiShifter.Editor.Route.v1` / `HiFiShifter.Editor.RequestRoute.v1`), and the host reads them
only during `notify`; a static pointer saves one allocation and leaves no ambiguity about who owns
the memory.

## `OwnedAttributes`

The attribute table of a message. Why allocated separately from the message: `getAttributes` hands
out another COM interface, which the host `addRef`s and releases on its own. With separate
counters this is the only shape that does not free the memory twice when the host releases the
message first and the attributes later.

## `message_set_id`

`setMessageID` is a no-op for us: the message id decides the semantics of the message, and we send
only two kinds, both fixed at allocation. Letting the host (or a proxy) rewrite it would allow the
peer to read "route" as "request route", a meaningless combination. Even a no-op carries the
panic guard: the contract of thread-model section 1.1 is that every host-callable entry has its own
panic containment, with no exemption for trivial bodies.

## `message_attributes`

Hands out a borrow, not a new reference: the attribute table belongs to the message and goes away
with it, which matches the actual semantics of the VST3 SDK `IMessage::getAttributes` ("Returns
the attribute list associated to the message"). It used to `AddRef` one, while the only reader in
this repository (`read`) does not release under the borrow semantics, so every route receipt leaked
one reference of the attribute table, which stayed at 1 forever after the message was released.
Changing back to "hand out a reference" would force the reader to distinguish host-owned messages
(the host's `getAttributes` most likely hands out a borrow, so releasing it is a use-after-free).
The borrow convention is safe for both sources.

## `attributes_set_int`, `attributes_get_int` and the float and binary entries

We neither publish nor consume numeric or binary attributes (the attribute table carries exactly
one string key, the editor route; see `attributes_query`), so the four entries always answer "not
implemented". A trivial entry does not mean it may go unguarded: the guard is the contract of
thread-model section 1.1, and missing one turns the full `check-ffi-guards.py` gate red.

## `attributes_set_string`, `attributes_get_string`

The `TChar*` of `setString` is UTF-16 on Windows and NUL-terminated (there is no length
parameter); this matches the declaration in `ivstattributes.h` one to one, and one wrong bit reads
memory through. The size of `getString` is in bytes (not characters) and the caller guarantees the
buffer is large enough.

## `read`

`getAttributes` hands out a borrow (the table belongs to the message and disappears with it); it
is only read inside this callback and not released; releasing it on a host-owned message would be
the real use-after-free.

## `owned_message_tests` and `ffi_guard_tests`

- The own message object and the own reader use the same ABI. If field order, `TChar` width or the
  byte semantics of `getString` disagree anywhere, the symptom is a silent handshake failure, not
  a crash but a whole empty UI.
- `getAttributes` hands out a borrow that lives as long as the message. Repeated calls must return
  the same pointer: there is only one attribute table. See `message_attributes` above.
- Every host-callable entry carries its own panic containment and is harmless for garbage
  pointers. The contract of thread-model section 1.1 is that a panic crossing the FFI boundary is
  an abort, hence a DAW crash. The editor message entries were added later and a missing guard
  once turned the full gate red; this pins the behaviour of the five entries for invalid pointers,
  both that the guard exists (no panic) and that the honest return values of the stubs are not
  changed casually later. The "host pointers" passed in are all dangling or garbage, which is
  exactly the case the guards catch; none of the five entries dereferences `this`.
