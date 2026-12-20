# strokes.rs

Source: `backend/hifishifter-plugin/src/editor/host_key_relay/strokes.rs`

The key vocabulary for relaying: the cross-platform identity of one key press.

## Why DOM `KeyboardEvent.code`

Not a key code or a "named key token": `code` is the layout-independent physical key name (the
same physical key gives `KeyQ` on US and AZERTY layouts). It is also the only thing the page can
get stably: `e.key` changes with layout and Shift, `e.code` does not. The native side translates
it to the platform key code, so the criterion exists once and each platform writes its own
conversion.

## Why only named keys

Printable characters are the territory of typing: they have their own bindings in the plugin
(`s` split, `g` group), and relaying the unbound ones too would turn the plugin window into a
transparent keyboard forwarder. A user typing on a surface without a text box would get either no
reaction from the host or an action they never expected. Named keys have no such ambiguity:
nobody "types on the timeline".

## Why the table

It is both a whitelist (anything outside is rejected, no guessing or approximating) and a
cross-language contract (`frontend/src/services/hostKeyRelay.table.test.ts` compares each entry
with the frontend `RELAYABLE_CODES`). Drift between the two shows up as "pressed and nothing
happened, with no hint", the hardest class to debug.

## `CODES` and `KeyCode`

A string table rather than an enum: an enum would need a second "name to variant" mapping here,
and "added to the table, forgot the mapping" would be a bug found only by tests. `KeyCode` holds a
`&'static str` from that table, so it is already validated and the type itself guarantees the value
is in the table, stronger than a `String` that could be built outside the table anywhere.

`relayable_codes` exists only in test builds: production reads the table only through
`KeyCode::parse`, and listing the names only serves the "table is self-consistent" and "matches
the frontend table" assertions.

## `Stroke::is_bare`

Modifier keys are never relayed because reposting window messages does not update the thread's
async key state: when the host reads `GetKeyState(VK_CONTROL)` it sees "Ctrl not pressed", so
`Ctrl+Home` is interpreted as `Home`. Async key state is updated only by real input events, and
that path (`SendInput`) needs stealing focus first, which this feature explicitly does not do. So
"a chord cannot be handed over faithfully" is a Win32 semantic limit, not laziness: better to
send nothing than a wrong key.

## `Stroke::from_json`

It accepts flat and nested shapes. The frontend now sends the modifier bits flattened
(`{ code, action, ctrl, shift, alt, meta }`). Earlier they were wrapped in `mods` while this code
only read flat fields, so every modifier bit was silently read as `false`. Reading both shapes
keeps a page that has not been updated from downgrading a chord to a bare key, which would be
worse than not relaying (the host would execute a different command).

## `OwnedStrokes`

"Owned" rather than "relayable": the relayable set is the unbound keys, a complement that cannot
be enumerated (users can rebind at any time, and letters and digits are not a finite table). The
set of keys the plugin owns is finite and the frontend already computes it (the merged key map).

So the native gate is: reject relaying a key that is in the owned set. It guards against "the page
borrows the host's hand with one invoke to press a key it also uses" (worst case `Delete`: the
plugin deletes a clip and the host deletes its own object).

An empty set rejects everything: empty means "we do not yet know what the plugin owns". Letting
keys through would remove the gate entirely (a buggy page could press any key with the host's
hand); rejecting only makes relaying temporarily ineffective, and the frontend publishes at mount,
so the window is milliseconds. There is only one conservative direction.

`from_json` caps the list at 128 entries: the default table has 81 real bindings and user
additions will not reach that order of magnitude; there is no reason to accept an arbitrarily
long list.

## `OwnedStrokes::blocks_unbound_relay`

It blocks only entry B (`action` empty = unbound key): "no binding hit" is a fact the frontend has
just decided, and this is a re-check against drift between the two key tables. Entry A (a binding
hit but the capability matrix rejected it) is exempt: its keys are by definition in this set, both
come from the same key map, and gating it would reject all of entry A. Although the key is attached
to a plugin action, the plugin has declared "this belongs to the host" (the transport, metronome
and local recording families), so at that moment the key is not owned by the plugin.
