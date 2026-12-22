# mod.rs

Source: `backend/hifishifter-plugin/src/editor/host_key_relay/mod.rs`

Host Key Relay: the policy for yielding host-specific shortcuts back to the host.

## The problem

In a host without ARA support the plugin cannot get `ARAPlaybackControllerInterface`, so
`playback.toggle` / `playback.stop` are necessarily rejected by the capability matrix and only
a message "the current host does not provide this interface" appears. But when the user presses
Space they mean "let the host play", and keyboard messages do not bubble to the parent window,
so the host never receives the key. The result is a dead corner: the plugin cannot do it and the
host never got the key.

This module is only responsible for "how to yield, and did it work". Whether a given key press
should be yielded is decided by the frontend (capability bits, key bindings and focus scope live
there and can be tested exhaustively). Each side answers half; the interface has three fields
and no criterion is duplicated.

## Three layers: Policy / Primitive / Fidelity

- Policy (this file): which family to yield, verify first or yield directly, how many times to
  post, when to speak. No `#[cfg]` is allowed: changing platform changes only the Primitive.
- Primitive (`windows.rs`, a future `macos.rs` / `linux.rs`): the step that really hands the key
  back to the host.
- Fidelity (self-reported by the primitive): directly decides whether the Policy needs a probe
  and whether to prompt.

| Fidelity | Probe? | Observation window? | Prompt on failure? | Platform |
|---|---|---|---|---|
| `PassThrough` | no | no | no | macOS (responder chain) |
| `Synthetic` | yes (avoid double trigger) | yes (did it work) | yes | Windows, Linux/X11 |
| `Unavailable` | n/a | n/a | one line at once | Wayland / platforms without an editor window |

Why `Unavailable` is not "do nothing": when it cannot be done, say so on the spot instead of
letting the user press the same key repeatedly and get silence every time.

Iron rule: forward only the key that was pressed and never translate intent. The host action
table is not queried (it cannot be enumerated), and there is no mapping like "play key sends some
action id". When the user presses Space the host receives Space.

## `Fidelity::PassThrough`

Allowed although nobody in this repo constructs it today: only the Windows primitive
(`Synthetic`) exists, and this level is constructed by the macOS responder-chain yield. Keeping
it is not pre-building but the precondition for a platform-independent Policy: without it
`Arbiter::new` would have to branch per platform, which is exactly why this module exists.

## `Fidelity::Injected`

Why a separate level: `SendInput` updates the thread key state and goes through the host's own
message loop, so modifier keys are faithful and hosts that decide shortcuts by focus / key state
also match. The cost is lending focus to the host window temporarily (see `FocusLoan`), so it is
only enabled after the synthetic path was proven ineffective for that key (see
`Arbiter::escalate`).

## `Reading`

Only `playing` is looked at: during playback the position always moves, so position says nothing
about whether the host moved (it also changes on seek while paused). A play/pause flip is the only
hard evidence that the host received the key.

## Constants

- `PROBE` (90 ms): host action, then an audio block `kPlaying` (at most 1024 frames at 44.1k,
  about 23 ms), then the 20 ms UI tick; 90 ms is 3-4 ticks, enough to see clearly without
  hurting feel. Paid once only (see `Gate`).
- `OBSERVE` (400 ms): several multiples of a 4096-frame @44.1k host buffer (about 93 ms), still far
  below "the user thinks it hung".
- `RATE_WINDOW` / `ESCAPES_PER_WINDOW`: the protocol layer already blocks "host bounces the key
  back to the plugin" (we return `K_RESULT_OK` only for c/x/v/z/y), but that is our own
  convention; the host's hooks may still bounce keys back, hence this extra guard.
- `HOST_NATIVE_TTL` (five minutes): the conclusion comes from a single probe observation, which
  only watches whether `playing` flipped. A project ending, a loop wrap or the host pressing
  space elsewhere can make a key that the plugin should handle be recorded as "host handles
  it". The old implementation was permanent: one misjudgement and the key was never delivered
  again in the session, and the only way out was reopening the plugin window. Five minutes
  covers "the user leaves for a while and returns" without letting a real misjudgement live too
  long.
- `ESCALATION_TTL` (two minutes): half of `HOST_NATIVE_TTL`; its cost is one extra focus loan (the
  user may see focus change for a moment), so a misjudgement should live two minutes rather than
  the whole session.

## `Effect`

There is no "tell the user" effect: relays succeed and fail silently. On success the host started
moving, which is the feedback; on failure the user's next step is anyway "click the host window",
and a warning half-cropped by a status bar would not help. The evidence left is the diagnostic log
and the diagnostics package reading, which answer "is this feature working at all", a support
question and not an operation question.

`Effect::Trace` makes logging an effect so the state machine stays a pure function: it only
declares what happened, the caller decides who writes the file, and tests can assert the trail
without capturing logs.

## `TargetKind`

"Pressed and nothing happened" has two different causes: it was posted to a window that does not
handle keys, or the host never received it. Without this reading they look the same in the log,
and the places to change are far apart (target selection versus delivery itself).

`PreviousFocus` sits ahead of `RootOwner` because the host shortcut table usually hangs off the
message procedure of the window the user was actually using, not the main window. That handle was
already recorded (`wParam` of `WM_KILLFOCUS`) but no delivery path had used it.

## `HostKeyEscape`

One call, one verdict: do it, or return a structured reason. A two-step "can I" plus "do it" would
let the host change in between (foreground switch, window closed). `window` is a parameter rather
than a field because the window handle does not exist before `WM_NCCREATE` while the
`BrowserState` holding this primitive is built earlier; passing it as a parameter removes the
construction-order problem and keeps the primitive stateless (testable, rebuildable on any
thread).

`focus_host` is the last resort: focus really leaves and the user must click back to continue
editing in the plugin. It is the deterministic path, though: the host's own key table always
applies, unlike posting, which depends on the host. Returning to the previous focus window is
closer to what the user expects from "hand back" than jumping to an ancestor, and hits the host's
shortcut table more easily.

## `RejectReason::ModifiedKey`

It has no construction site now: the primitive decides by fidelity (see the two paths in
`windows::escape`) and the state machine no longer rejects for it. The variant stays in the
vocabulary because other platforms (`Unavailable`, a future synthetic-only platform) may still
answer "this combination cannot be sent"; deleting it would remove the only typed exit for that.

## `Arbiter`

`host_native` is a timestamp, not a boolean. The old implementation was a permanent latch: once a
key was recorded as host-native it was never delivered again in the session, while the criterion
(did `playing` flip inside the probe window) is polluted by any play-state change. One
misjudgement permanently killed Space, and the only way out was reopening the plugin window (even
the host). Each entry now carries a time and is invalidated by three exits:

1. older than `HOST_NATIVE_TTL`: forget (host behaviour may differ now);
2. the view regains focus: clear (the session restarts when the user returns to the plugin);
3. the transport reading makes a big jump unrelated to this relay: clear (see `tick`).

`injected` is kept separate from `host_native`: that table records "the host handles this key
itself" (so do not deliver); this one records "the host received our synthetic message and did
not react" (so deliver another way). One synthetic, opposite semantics. It expires because a
misjudgement (host busy or showing a modal) should not make the key take the more expensive path
forever; five minutes covers a user leaving and returning but is short enough that a
misjudgement does not live long.

`note_focus_regained`: the `host_native` criterion is whether `playing` flipped in the probe
window, which also changes for reasons unrelated to this relay (project ends, loop wrap, host
space elsewhere). Returning from another window is the clearest moment of "I wanted the plugin to
handle this key"; restarting bookkeeping there keeps a misjudgement from becoming permanent.

## `Arbiter::on_key`

Entry A: the plugin knows the key (a binding hit) but the capability matrix says it is not the
plugin's job. Such keys may be routed by the host to the plugin view (`IPlugView::onKeyDown`). If
the host already handled it and we post again, one Space press is handled twice (play then pause)
and looks like "nothing happened", worse than today. So it first waits 90 ms to see whether the
host moves by itself. `verifiable` = whether the effect of this action shows up in `playing`.

`Reading { playing }` can only verify transport actions. For the metronome and local recording,
`playing` never flips whether or not the host got the key, so a probe would waste 90 ms and then
treat "the host did not move" as a conclusion that does not hold. For unverifiable actions it
skips the probe, relays once and marks the observation unverifiable.

`on_key` is `cfg(test)` because production uses only `on_key_with`, which must answer "is this
verifiable" explicitly; the thin wrapper only serves tests and without the `cfg` it would be an
always-true `dead_code` exemption.

In the `Unavailable` gate the key is taken but nothing is done: the frontend already decided
"the plugin cannot use this key", and answering "not taken" would only make it fall back to "the
current host provides no such interface", pointing the user at a dead end. The conclusion is left
in the log: this platform has no relay primitive.

Settling expired pending at entry: its progress is driven only by `ui_tick`, which is gated on
"is this instance the owner". If the owner briefly fails, the probe never settles and every later
key gets `Rejected(InFlight)` until the window is reopened. Settling by `now` at entry is the only
fallback that does not depend on the timer: expired windows are voided.

Modifier keys are not rejected here: the synthetic path really cannot hand over a chord
faithfully (`PostMessage` does not update key state), but the injected path can. The primitive
rejects by fidelity and this layer decides only "should we yield".

Single flight applies to probes only: a probe concludes from whether the baseline flipped, and a
key arriving meanwhile pollutes the baseline. An observation window is not single flight: it only
answers "did the last relay work", it is bookkeeping and not a gate. Letting it block the second
press would make two quick Space presses (play / stop) take effect once, although they are two
intents. A replaced observation only loses the record of "did this one work", at no cost.

Unverifiable actions (metronome, local recording) never conclude however long one waits, and a
probe would only cost 90 ms of feel. The gate is not switched to Relay because "does the host
handle this key itself" is still unknown; after the switch the next verifiable transport key would
never probe again and double triggers would return.

## `Arbiter::on_unbound`

Entry B: the plugin does not know the key (no binding hit). It neither probes nor observes: the
plugin does not handle it, so there is no "plugin once plus host once" double trigger, and the
probe would waste 90 ms. The observation window likewise has no "did it work" to judge, only
"sent".

It does not deliver while a probe is in flight. Entry B does not probe but shares the host
reaction with entry A: a post inserted in the probe window flips `playing`, and `tick` records
the probe's key as host-native (the latch is on `pending.stroke.code`, not the key actually
posted), so Space would be `Rejected(HostNative)` forever. Same reason as the single flight of
`on_key`; the cost is only that unbound keys are not posted or counted in the rate window during
those 90 ms.

## `Arbiter::tick`

A late reading upgrades the observation to verifiable with the first reading as the baseline. It
does not judge success immediately: the fresh baseline has not been influenced by the
post-relay host yet.

When the observation expires and the host still did not move, a synthetic message was posted and
the host did nothing. This is the only moment that separates "the host does not handle this key"
from "the host cannot receive this kind of delivery". The latter was the field case (VEGAS: all
four `no-response` hits) and its only fix is real input next time. Silence still holds toward the
user: escalation only changes how the next post is made and never appears in the UI.

## `Arbiter::settle_expired`

It only voids and never concludes. Expiry means "we did not see the result", which is no
information, not "the host did not move". Concluding would record a miss as "the host does not
handle this key" (or the reverse), the most expensive class of error in this module. After voiding,
the next key probes once more.
