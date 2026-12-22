# useDebouncedCallback.ts

Source: `frontend/src/utils/useDebouncedCallback.ts`

Debounced callback.

## Why it is needed

Some controls' change handlers dispatch a **synchronous Tauri command**. In Tauri 2.10 only `async fn` commands go to the thread pool — the **command body of a plain `fn` command is executed inline on the UI thread** (`ExecutionContext::Blocking` / `body_blocking` of `tauri-macros`), so any backend time blocks the window message pump. Calling such a command per notch (wheel, repeated clicking) accumulates about 5s of starvation and is judged "not responding".

Frame coalescing (`useFrameCommit`) solves "coalescing within the same frame"; continuous operations across frames also need **debouncing**: only really send once after the operation stops.

## Difference from `useDebouncedPersist`

That one is for localStorage only (synchronous disk I/O), and its documentation already notes it currently has no users. This hook targets "sending commands", and **re-sends** the last one on unmount — a user closing the window right after changing something is a common operation, and dropping that change is equivalent to the change not taking effect.
