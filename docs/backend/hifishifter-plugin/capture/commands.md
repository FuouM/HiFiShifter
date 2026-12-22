# commands.rs

Source: `backend/hifishifter-plugin/src/capture/commands.rs`

Capture commands: the single entry for UI-driven recording and take management.

## Why these commands skip the session dispatch of `editor/commands.rs`

That path faces `EditorSession`, and `EditorSession` holds only a `Weak<DocumentSession>`: it cannot reach
`ExtensionOwner` and therefore cannot reach the capture storage. All Capture state lives on the owner, so
the entry hangs on the view layer (which already has `link.owner()`; `set_transport` takes the same road).

Why it returns `Option`: the view layer first asks "is this a Capture command"; if not, it hands the
command to the session as before. Integrating this module therefore has zero effect on existing commands.

## `capture_start`

Why this must be refused first: when the host already hands audio to us through ARA, recording once more
from the input bus is another material source and the two overwrite each other. It was silently allowed
before, and the user would record in an ARA host something unrelated to what the UI shows.

## `capture_stop`

Why a user action leaves one line: "capture ended automatically after 1 s" first has to be told apart:
the user pressed stop, the host stopped and the capture was closed automatically, or the cap was reached.
All three look identical in the UI; the user action happens only here.

## `status_json`

Why camelCase: it matches the existing bootstrap / command payloads, and the frontend knows only this
naming. `ara_bound` lets the UI say "this host does not need Capture" instead of a button that does
nothing: the entry is now visible unconditionally (see `captureEntry`: shape detection waits for a 5 second
grace period and cannot serve as a visibility criterion), so the panel must itself answer "am I useful
here".

Why the shape lives in the runtime: the CLAP shell has to give the same JSON (the frontend knows only this
shape); the three readings only this shell knows are added here: ARA binding, output arbitration result and
block diagnostics.
