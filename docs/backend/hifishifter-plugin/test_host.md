# test_host.rs

Source: `backend/hifishifter-plugin/src/test_host.rs`

A complete test ARA host boundary: stable interface storage, real PCM reads, reader lifetime
counting, **all** optional controllers (content access / model update / playback) and an
in-memory archive.

## Why the three controllers are wired up too

They used to be all `null`: the host provided only audio access and archiving, so "did the
plug-in actually request playback or report a model update" was **not observable** in tests,
and any wiring error (callback signature, hostRef, lifetime) would go undetected. With them
wired up, tests can assert that "the request really reached the host" and can cover the real
playback and archive paths.

## Why it does not replicate the ARA reference host point by point

This fixture is a **minimal observable host**: audio reads are real, counting is real,
archive round trips are real. Content access (note / harmony / tempo annotations) deliberately
answers "unavailable". That is not a simplification but an honest statement that this plug-in
does not consume those annotations (add them when it really does).
