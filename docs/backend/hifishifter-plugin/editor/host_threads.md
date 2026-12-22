# host_threads.rs

Source: `backend/hifishifter-plugin/src/editor/host_threads.rs`

The host thread identity table: who is on which thread, and how to deliver a request there.

## Why a second role is needed

The native extension API of REAPER only accepts its own model/UI thread (the five guards in
`host/reaper` plus `host::marshal`). ARA playback control requests have a second guard of the same
kind, pinned to the ARA model thread:

```text
[cmd] stop_audio failed: invalid state: host playback request off model thread
```

That guard lives in the vendored `ara2-bridge-plugin` (triple-checked, a dirty tree refuses to
compile) and must not be changed. The only correct solution is to deliver the call back to the
required thread from our side.

## Why `host::marshal::scoped` cannot be reused

`scoped` borrows the caller's stack frame and only works if the poster waits in place. The ARA
model thread does not guarantee that it returns to our code within the time we are willing to wait
(the host may be idle when the user presses play). So the shape "wait 250 ms, void on timeout"
necessarily fails here, and the field log is its fingerprint:

```text
[cmd] play_original failed (client): host thread did not pick the request up within 250 ms
[cmd] stop_audio    failed (client): host thread did not pick the request up within 250 ms (3 still queued)
```

The number in brackets keeps growing: tasks were queued but the pump was not on that thread. Three
things changed together:

1. The pump is installed on the model thread (the four callback entries of `ara::model`, see
   there).
2. Delivered tasks own their data, so they can stay in the queue until the next callback (instead
   of being voided).
3. When nothing arrives in time the answer is "queued", not an error.

## Only playback requests

The target of this queue is the host model thread, and inside a model callback stack we are
currently being called by the host. Letting an arbitrary closure into the queue would allow
re-entering the model at that moment, which is undefined behaviour. So the public entry accepts
only [`PlaybackRequest`]: three requests defined by ARA that the host should handle asynchronously
anyway.

## `PlaybackRequest`

An enum rather than a closure: the type confines it to three pure host requests, turning the
re-entry risk from "constrained by a comment" into "inexpressible at compile time".

`StopAtPosition` is one request because splitting into Stop plus SetPosition would be two
deliveries and two tickets; if both were queued, the later ticket would judge the earlier one
"superseded", the stop would be skipped and only the positioning done: the user presses stop and
playback continues.

## `SupersessionDomain`

Why it is needed: requests can stay in the queue until the next callback. If the user presses play
and immediately stop, both run at that moment, and the later one is the user's current intent.
Letting an old request find at execution time that it was superseded avoids "pressed stop and a
few seconds later playback starts".

Why per endpoint and not per process: supersession only applies within one ticket domain (one
`PlaybackEndpoint`, i.e. one ARA document). With process-level tickets, any delivery from any
document would judge queued requests of other documents "superseded" and drop them silently,
giving "pressed play and nothing happened" with several project tabs or two instances. The ticket
domain follows the endpoint so the supersession semantics live in the same domain as the user
intent.

Why two ticket kinds inside the domain: `Start` and `StopAtPosition` are the same intent
(transport: play or not, stop or not) and supersede each other; `SetPosition` is another intent
(position: where the playhead is) and must not void a queued `Start` / `StopAtPosition`. When the
user presses stop and then clicks the timeline, both must happen (stop first, then position). One
ticket for the whole domain would bring back "pressed stop and it does not stop" within a single
document: after a Stop is queued any timeline click would judge it superseded.

Test background (`supersession_is_scoped_to_one_endpoint_and_split_by_intent`): tickets used to be
a process-level static; any delivery (even from another document) advanced the global counter and
silently dropped other documents' queued requests, so play in A did nothing because transport had
moved in B. Scoping by domain fixes that half; the other half is within a domain, where one ticket
would let a queued Stop be voided by an independent SetPosition. The decision methods are on
`SupersessionDomain` so the three directions of the contract can be pinned without a
`PlaybackRequestHandle` (which only the vendored bridge can construct from a real host interface).

## `MODEL_REQUEST_GRACE`

Why it was reduced from 2 s to 250 ms: the old wait kept the window thread blocked for the whole
limit (every transport click froze for 2 s when the host was idle). During that time it could not
pump tasks targeting the UI thread in `host::marshal`, concurrent host receipts were delayed and
marshal timeouts could cascade. 250 ms matches the `host::marshal` pickup timeout: beyond it the
task stays in the queue and runs on the host's next model callback. The conclusion is "host
requested", not an error, so the user perceives no change.

## `deliver`

The job must be `'static` because when nothing arrives in time it stays in the queue while the
caller leaves the stack frame immediately.

## Test notes (`host_threads/tests.rs`)

The queue is process-level state, so parallel cases see each other's jobs. The tests share the
single global lock with the marshal tests: both families write the same queue, and one
module-local lock each equals no lock (one side fills the queue, the other hits Backlog).

`a_request_for_a_thread_that_never_pumps_stays_queued` is the site of the incident report: a task
was queued on a thread with no pump and the caller got an error every time, so the user saw
"playback does not work". Downgraded to "queued", the same request really runs on the host's next
model callback.
