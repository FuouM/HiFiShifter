# mod.rs

Source: `backend/hifishifter-plugin/src/editor/mod.rs`

The in-plugin native GUI host: the native view starts no standalone app and does not take over the
host message loop.

## `TEMP_SWEEP_TARGETS`

The table maps "local data subdirectory" to "directory name prefix".

Why it lives here and not in `temp_sweep`: that module compiles only in non-test builds (a test
process must not delete real user directories), so constants and tests inside it would not take
part in `cargo test`, and a defect such as "one class of directory is no longer reclaimed" would
turn no test red. With the table at the `editor` level the criterion (the entries of
`TEMP_SWEEP_TARGETS`) can be guarded by an ordinary unit test.

Why the webview has two prefixes: `view-<pid>` is the WebView2 profile shared by both formats (one
shared view stack, see `gui/windows.rs::profile_directory`); `clap-<pid>` is an old directory name
from the time the CLAP shell had its own implementation. It must still be swept or old directories
on those machines are never reclaimed. Both have the same root and criterion (owner process has
exited), so one pass handles them.

The unit test `the_temp_sweep_table_covers_both_webview_profiles` guards this: a missing prefix
raises no error, and the host leaves a user data directory of several hundred MB on each start
until the user notices (VST3 once accumulated 147 directories, 7.1 GiB that way).

## `host_main_thread_tick`

There is only one copy because VST3 hangs on the REAPER `plugin_register("timer")` and CLAP on the
`on_timer` and `on_main_thread` of `clap.timer-support`. The drivers differ but what each tick does
is identical. This sequence used to be written in `host/reaper/host_timer.rs`, CLAP had no
counterpart, and so none of its host-side periodic work ran.

## `TickPhase`

Why the phase is returned: `[host] timer callback took 44ms` only said "this tick was slow", yet a
tick contains two unrelated things: draining editor command delivery (marshal_pump) and the host
periodic work (heartbeat: clock sampling, geometry/manifest enumeration, JSON). A slow first means
"an editor command ran long on the host thread", a slow second means "we enumerated too much on this
thread"; the remedies are opposite, and the old reading forced reading the source to tell them
apart.

Only the slowest phase is reported, not both: the question is "who ate this tick"; the sum is
already given by `total`, and a slow tick produces one line so the log is not inflated by itself.

## `pump_host_thread`

Separate from `host_main_thread_tick` because the VST3 `IPlugView` callbacks (`getSize`, `onSize`,
`canResize`) and the CLAP `clap.gui` callbacks are evidence that "the host is on our UI thread
now": there only the queue should be pumped (microseconds), not the whole heartbeat (clock sampling,
enumeration, JSON). Previously the CLAP gui callbacks did not even pump, so on hosts without
timer-support editor commands waited until the user dragged the window.

## Test notes

`session_teardown_errors_are_terminal`: the frontend stops polling permanently on `terminal`, so
classifying a terminal error as `transient` would bring back the "answer a terminal error 19,056
times" defect in another form.

`recoverable_conditions_stay_transient`: "not connected yet" and "host refused" are temporary; a
view always passes through them between component creation and binding, and a terminal verdict
would make the UI claim "session ended" right after opening.

## `pin_module`

Pins this module into the host process: the reference count goes up permanently, so the host's
later `FreeLibrary` / `dlclose` no longer really unloads the code pages.

Why it is needed: three kinds of background entities outlive any unload negotiation, and the host
knows nothing about them: slow-lane tasks measured in minutes (31-134 seconds in benchmarks), the
Linux remote editor's `hfs-editor` driver thread polling every 20 ms, and the abandoned private GTK
thread (`gui::shutdown` gives up after 5 seconds). Any of them executing after `ExitDll` lands on
unloaded code pages and crashes the host (review round 5, section 3). Rather than negotiating
"please do not unload" with the host (returning false from `ExitDll` does not bind the host), the
unload becomes a harmless reference count decrement.

Why irreversible: `PIN` / `RTLD_NODELETE` have no inverse. This generalizes an existing trade-off:
a WebView2 view is already pinned the same way once opened (`pin_callback_code` in
`gui/windows.rs`, whose comment says a development upgrade needs a normal host exit). The trigger
is the moment background work really starts: a slow-lane task begins, or a remote/embedded editor
attaches.
