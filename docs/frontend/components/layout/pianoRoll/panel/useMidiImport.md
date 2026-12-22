# useMidiImport.ts

Source: `frontend/src/components/layout/pianoRoll/panel/useMidiImport.ts`

The parameter editor's **MIDI import**: dialog state, import parameters, drag-and-drop intake and "import as Clip".

## Why a separate hook

This feature has a whole set of its own state (import position, gap filling, BPM source, multi-track merging, tempo/time-signature/key-signature mapping, target parameter… 15 `useState`s in all) and a whole path of its own (toolbar button → file dialog → drag-drop → preview selection → write). It has no intersection with canvas, scrolling or drawing, yet spread this state out on the same level as the panel's other 380 bindings.

## It owns its state

Unlike the earlier cuts (which moved pure functions away), here `useState` is moved in too. That is fine: the hook call order only requires being **stable across renders**, not matching the position in the original file; this hook is called only once in the model, at a fixed position.

## How dependencies are obtained

5 inputs come from the model (`Pick<ModelDeps, …>`), and everything else relies on its own state and imports. Function bodies are moved over as is, destructuring back into local variables at the start.

## Boundary

It is responsible only for the state and commands of "the import itself"; the `importMidiAsClip` that actually persists goes through the backend.
