# hostLinkPluginStore.ts

Source: `frontend/src/features/hostLink/hostLinkPluginStore.ts`

The pull point for the plugin-side "export to HiFiShifter" state.

## Why polling

Export in the plugin backend is **asynchronous** (it has to write audio, possibly hundreds of MB), and command dispatch and the actor loop share one thread; writing synchronously would leave the UI unresponsive for the whole export. So `host_link_export` returns immediately, and real progress and results are polled via `host_link_status`.

## Why a module-level store

The control hangs on the status bar, and the status bar belongs to `AppInner`; putting a 250 ms-level polling `setState` there would drag the whole application tree into re-rendering every round (the same trade-off as `pluginApplyStore`).

## Why a terminal state stops polling

After the session ends the backend answers the same error to every poll; measured, one terminal error was answered tens of thousands of times and flooded the log (see `pluginApplyStore`). So a terminal state **stops** polling.
