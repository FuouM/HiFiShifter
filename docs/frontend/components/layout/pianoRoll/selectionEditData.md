# selectionEditData.ts

Source: `frontend/src/components/layout/pianoRoll/selectionEditData.ts`

The data layer of the bottom parameter panel's "selection drag editing".

## Why this module is needed

Parameter curves are not loaded in full: each time, `usePianoRollData` pulls only a "visible ±1 viewport" window from the backend, and at low zoom downsamples by canvas width (adaptive stride), otherwise long audio would pull back hundreds of thousands of sample points. This window (`paramView`, abbreviated pv below) is **for display only**.

Once the downsampled pv is written straight back to the backend, the full-resolution curve is overwritten — unacceptable data distortion. So editing must take another path:

```
Display: pv (possibly downsampled)      — drawn only, never written back
Editing: this module fetches full-resolution data — transformed, then written back frame by frame, without distortion
```

Also, a "select all" selection can cover the whole project, and pulling the full amount at once would block the main thread. Here everything is sent and received in `CHUNK_FRAMES` chunks, yielding the event loop between chunks, so that however long the project is it will not freeze.

## Relationship to usePianoRollInteractions

The interaction hook is responsible for gestures and state; this module is responsible only for "fetch / write back", holds no UI state, and is easy to test on its own.
