# host_action.rs

Source: `backend/hifishifter-plugin/src/host/reaper/host_action.rs`

Entry point for invoking the host's own actions (main-section commands).

## Why it is needed

REAPER's extension API has two things with no setter at all:

- creating a pitch envelope on a take: `GetTakeEnvelopeByName` returns null when there is no
  envelope, and "create one" has no entry point of its own;
- changing a take's playback direction: reverse is the structure `<SOURCE SECTION MODE 3>`, not a
  field (see `super::source_direction`).

Both used to be done by rewriting the item state chunk. Measured on a real host (REAPER 7.85):
for an item carrying an online ARA FX, `SetItemStateChunk` always returns `false`, even for an
unchanged write-back (evidence in the `super::take_env` docs). Under take FX placement the item to
change is exactly the item hosting this plugin, so both operations necessarily fail there.

The host can obviously do it; it just does not expose the entry to extensions. The only channel
that borrows the host's own way is its action table: `Take: Toggle take pitch envelope` creates
the envelope and `Item properties: Toggle take reverse` flips the direction. Both were verified
on a real host: they succeed with an ARA instance online, and the written structure matches a
host toggle byte for byte (`MODE 3` + `SOFFS = D - forward end`).

## Three rules that must hold

1. **Resolve by name, never hard-code command ids.** The action table belongs to the host, and
   the name is its public identifier. The command id is only a fallback when the name does not
   match, and the host must still recognize it (`kbd_getTextFromCmd` non-empty).
2. **Actions act on selected items only.** Without changing the selection the action would add the
   envelope to / flip every selected item of the user, which is data corruption. So snapshot the
   originally selected items (`CountSelectedMediaItems` + `GetSelectedMediaItem`), clear once with
   `SelectAllMediaItems(false)`, select only the target, run, and restore as before. Cost is
   independent of project size; an earlier per-item selection pass over the whole project froze
   the host main thread for 2 s on a real host.
3. **Align the active take too.** The action applies to the item's active take. When the target
   take is not active, switch to it first (`I_CURTAKE`) and switch back afterwards; otherwise
   "create an envelope on this take" lands on a sibling take.

## Threading

Same rule as other host entries: when not on the host thread, marshal there and wait in place
(raw pointers cross the boundary as `usize`).

## Cache

The action table is static (it changes only with host version or language), and enumerating all
4400 actions costs thousands of host calls each time. The resolved result is cached on
`super::NativeHost` by fallback command id and stays valid for life.

## `SECTION_MAIN` (unique id 0)

REAPER's `kbd_*` family needs a `KbdSectionInfo*`, and the main section is the one with unique id
0. Measured: `SectionFromUniqueID(0)` returns a non-null pointer and `kbd_enumerateActions`
enumerates 4390 actions with it (including the two this module needs).

## Selected-item restore cap

Bounded by the number of selected items rather than the number of items in the project: restoring
touches only the originally selected items (see `run_item_action`), independent of project size.
A project with thousands of items usually has one or two selected.

## `kbd_enumerateActions` signature

The signature is copied verbatim from the reaper.exe API registry: `KbdSectionInfo*,int,const
char**`. The out parameter is a pointer to the name (`const char**`), not a caller-provided
character buffer. An earlier "buffer + length" implementation read the pointer written back by
the host as a string, so names never matched.

## Open in built-in MIDI editor

The plugin's MIDI write-back is read-modify-write, and some host MIDI semantics (MPE,
articulation, item-level quantize, take FX chain) are not in our model. Rather than pretend to edit
everything, the user gets an exit to "go back and edit in the host", and this action is that exit.
It uses the same "select only the target" machinery because the host's built-in MIDI editor opens
the active take of the selected item; without narrowing the selection the user might open someone
else's item.

## Build peaks for selected items

`PCM_Source_BuildPeaks` is absent on some host versions, and that path requires "select first, then
run the action". Going through here costs a temporary selection change, so it is only a fallback;
the preferred entry is source level (see `super::media::HostTrackTarget::kick_peaks`).

## Name matching with the `||||||` separator

A REAPER action description may be `localized text |||||| English` (on a real host the MIDI/OSC
batch looks like this). The part after the separator is the language-independent identifier, so
only it is compared; without a separator the whole string is compared. Comparing the whole string
would judge every action on a localized host as "missing".

## Selection restore on failure

Restoring on success or failure alike leaves the user's selection and active take as they were. If
not, "clicking convert once" would change the whole selection in REAPER.

## Name-resolution log line

When borrowing a host action goes wrong, this log line is the only thing at the scene of a bug
report that tells "the name did not match" from "the action ran but had no effect".

## Take index lookup

Not finding the bound take is an error: with a complete API but no bound pointer from the
enumeration, the take was deleted or rebuilt and the binding pointer is stale. Returning `None`
would let the toggle actions below (reverse / create pitch envelope, both landing on the item's
current active take) flip the wrong take. Reverse is a destructive change on the host side, and
the rollback after a failed edit only knows the bound take (which was never touched), so a flipped
sibling take could only be repaired by the host's own undo. Report the error so the action never
runs. `None` is reserved for hosts with no take enumeration API at all: such a host cannot switch
the active take, and on a single-take item (the normal case) the action lands on the bound take,
the only fallback.
