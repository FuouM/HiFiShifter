# PlayheadTimeReadout.tsx

Source: `frontend/src/components/layout/transport/PlayheadTimeReadout.tsx`

Playhead time readout.

Four mount slots (**only one** primary instance at a time, decided by `PlayheadTimeReadoutSlot`):

- toolbar: the BPM & Time group of the main window's ActionBar;
- statusBar: the right side of the main window's bottom status bar;
- trackHeader: a compact copy in the track header (smaller font, but **also shows both primary and secondary segments**);
- detached: the top bar of a detached window, using the 30Hz Redux sampling directly, with no cross-window visual interpolation.

## Why it became a single line

A two-line block wastes **height** in the toolbar: the main toolbar wraps by function group, and a two-line readout would push the whole toolbar one row taller, while the information it shows is exactly the same as one line. A single line also makes "primary unit · secondary unit" read as one sentence rather than two unrelated numbers.

## Why the secondary unit no longer uses `text-qt-text-muted`

It used to be pushed close to the background color: users saw "the secondary unit disappeared", not "it is secondary information". Secondary is expressed by the **separator**, not by lowering contrast — low contrast already carries the semantics of "disabled" in this UI.

## Why the track header also shows the secondary unit

Primary and secondary units are set by the user **separately**: setting two segments means both are wanted. The track header used to show only the primary unit (then called `compact`), so the same preference gave different information in different places — moving the readout lost half its content with no hint that this was intentional.
