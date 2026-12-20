# health_tests.rs

Source: `backend/hifishifter-plugin/src/render/extension/health_tests.rs`

Lock-free invariants of the health probes (`plugin_health` / `get_runtime_info`).

## Why a separate file

These tests do not check the output of a feature. They check that commands on the GUI thread
never take locks the actor holds for a long time. They judge a different thing from `bound_tests`
(binding / rebinding behaviour); mixed together, a failure would leave the reader unable to tell
whether binding semantics or lock ordering changed.

## Probes never take the timeline lock

`plugin_health` / `get_runtime_info` are polled at 4 Hz by the status bar on the GUI thread. If
they took the `timeline` lock they would hit the same ABBA as the actor: the actor holds the lock
while posting to the WebView, and posting needs the GUI thread to pump messages. The field symptom
was a red `BackendInvokeError` status bar. The test holds the lock on another thread for a long
time and requires the probe to still answer immediately; if the probe started taking the lock, the
test would wait until the lock is released, far beyond the budget.

## Probes never create a session

Creating a session starts the actor thread, scans the temp directory and initializes model
resources, which was the source of the old 30 s `get_runtime_info` timeout. A probe only has to
answer "is the session still there", so it must use the read-only `existing_*` entry points.
