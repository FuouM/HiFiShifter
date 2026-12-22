# fx_state.rs

Source: `backend/hifishifter-plugin/src/host/reaper/fx_state.rs`

Whether the host still feeds this instance's audio into the signal chain (FX bypass / offline),
read through REAPER's own native API.

## Why it is needed

ARA has no "bypass" concept: `ARAPlugInExtensionInstance` declares only the playback renderer,
edit renderer and edit view interfaces, and when the host bypasses an FX it simply stops calling
the playback renderer. The plugin only sees "nobody fetches this block". VST3 and CLAP have no
bypass query either: the VST3 `IComponent` has only `setActive` / `setProcessing` (bypass is done
by the host in its own signal chain), and CLAP 1.x has no bypass extension. So "am I bypassed"
can only be answered by the host's own native API.

REAPER offers two parallel families: track `TrackFX_*` and take `TakeFX_*`, each with four
functions (`GetCount` / `GetEnabled` / `GetOffline` / `GetFXName`). The module folds them into
a read-only view of one chain (`FxChain`): the caller picks which chain to read by placement,
and the decision logic exists once.

## The two chains are not symmetric: only tracks have a whole-chain switch

A track has `I_FXEN` ("fx enabled, 0=bypassed"). Takes have no counterpart: the field table of
`GetMediaItemTakeInfo_Value` holds no whole-chain switch (`TAKEFX_NCH` is only an internal channel
count), and the `TakeFX_*` family has only per-FX `GetEnabled` / `GetOffline`.

This asymmetry was once flattened for symmetry: the take chain read `B_TAKEFX` like the track
does, but the host returns 0 for any unknown parameter. A take FX instance that was not bypassed
at all was judged bypassed, the render entry was skipped entirely and the user heard complete
silence. The lesson lives in `ChainGate`: unreadable means unreadable; never let the default `0`
conclude something on the host's behalf.

### `TakeChainApi`

There is deliberately no whole-chain switch: `TakeFX_*` has no `GetChainEnabled` and
`GetMediaItemTakeInfo_Value` has no matching field. Reading a nonexistent `B_TAKEFX` because
"tracks have it, takes should too" made the host return 0 for the unknown parameter, which was
judged "whole chain off", silencing everything under a take FX. Admit "this chain has no master
switch" rather than guess.

### `FxStateApi`

The take side is optional because the `TakeFX_*` family entered the host later. Missing any one
function degrades the whole take side to `None` (take instances then report `Unknown` and render
as usual) instead of substituting the track chain.

### `TakeChain::chain_enabled`

Both answers ("no reading" and "chain enabled") keep the gate open, but one is a fact and the
other an assertion. Diagnostics must show that this bit casts no vote, or the next identical
failure has to be investigated from scratch.

## Why three states instead of a boolean

"Unreadable" and "not bypassed" must stay apart. If the former (old host, missing API, revoked
authorization, this plugin's FX not found on the chain) were treated as the latter, the plugin
would keep running neural synthesis on an instance the user already bypassed, which is the waste
this module removes. Treating it as "bypassed" the other way round makes the user hear nothing
without any hint. Three states avoid a silent wrong guess in both directions: `Unknown` takes
the pre-change behavior (render as usual).

### `FxBypass::encode`

The reader may be on the audio thread and the writer on the host thread; taking a lock to read a
three-state value is pointless, and one byte is the smallest shared form for it.

`Unknown` must be 0: it is the default of the `AtomicU8`, and the default must equal the
behavior before this change (render as usual). Any change that makes the default "bypassed"
silences every host that does not support this reading family (Cubase, Studio One, any
non-REAPER host) on the spot.

## Why "not found" never falls back to the other chain

Track FX and take FX are two unrelated chains. Looking at the track side when the take side finds
nothing treats "the switch of another instance on the same track" as one's own (see
`HostPlacement`), and both directions go wrong: a bypassed track instance makes the take instance
look bypassed (user hears nothing), and the reverse keeps computing in vain. So `read_chain` only
trusts the chain it was given, and zero matches means `Unknown`.

## `FxChain`

"Which chain" and "how to decide" are separate concerns. The decision (`decide`) is a pure
function pinned by test cases; with the chain behind a trait, both chains share one decision and
one error path, so there is no drift where the track copy is fixed and the take copy forgotten.

### `FxChain::name` buffer type

The buffer is `c_char`, not `i8`: the signedness of `char` is decided by the target platform
(`i8` on x86_64, `u8` on aarch64 Linux). Hard-coding `i8` only equals `c_char` on x86_64 and
would mismatch the signature of `FxName` (`*mut i8` vs `*mut u8`) when cross-compiling to
linux-aarch64. The buffer must follow `c_char` itself.

## `probe`

Kept apart from `read_chain`: placement probing only cares whether this plugin is on the chain.
Reading the enabled / chain switches too would cost a dozen extra host calls per probe, and
probing happens on every bind and every lazy evaluation.

## `ChainReading`

Delivering the evidence with the verdict matters because a wrong bypass verdict shows up for the
user as "no sound at all" or "bypassed yet burning the CPU", while the log has only one line with
the conclusion. Keeping the four raw readings on the same line lets the next report of that kind
show at a glance which reading was wrong. The take FX silence was exactly this: the verdict was
"bypassed" and the only abnormal one of the four facts was "whole-chain switch = off".

### `ChainReading::summary`

The denominator matters: `found=1` and `found=1/3` are very different situations, the latter
meaning other FXs are on the chain. When debugging "read the wrong chain" it is more useful than
the verdict itself.

## `decide`

Inputs are verified facts:

- `found`: how many FXs on the chain are this plugin (by class name);
- `enabled`: how many of them are enabled;
- `offline`: how many are offline (not loaded, not processing);
- `gate`: the whole-chain switch; `ChainGate::Unknown` means no such reading.

The verdict is "bypassed only when all evidence points to bypass":

- none matched => unknown (the host may have renamed the display name, or the chain holds other
  instances);
- any same-class FX enabled => active (with two instances of this plugin on one chain the host
  hands the region to only one of them, so "at least one in use" is the safe answer);
- all offline, or the whole chain explicitly turned off => bypassed (in both states the host
  gets no output from us);
- `ChainGate::Unknown` => this bit casts no vote. It is not "off", it means "this chain has no
  such switch".

## `ChainGate`

`Unknown` means "no such reading": take chains always, track chains when the API is missing or
the read is denied. Same discipline as `FxBypass::Unknown`: never treated as "off". In the
decision it is read as "this bit casts no vote": as long as every FX's own enabled / offline
says "in use", the gate is open.

## `combine`

Bypass is a property of each FX, and one ARA document can hold several tracks with one instance
each. Writing the verdict into one shared cell would make "track 1 bypassed" and "track 2 not
bypassed" overwrite each other: the reading would flip between two values every round, and each
flip invalidates the render input, so every instance recomputes a whole neural synthesis every
100 ms (the user sees "endless rendering").

Rule: bypassed only if all instances are definitely bypassed.

- any `Active`: somebody will fetch audio, so rendering is required;
- any `Unknown`: "unreadable" must behave as before the change (render as usual) and must not be
  dragged along by another instance's `Bypassed`, or that instance's user hears silence;
- no instance at all: cannot tell.
