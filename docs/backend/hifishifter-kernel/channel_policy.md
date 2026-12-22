# channel_policy.rs

Source: `backend/hifishifter-kernel/src/channel_policy.rs`

The single entry from the import channel policy to a take's `channel_mode`.

## Where the policy takes effect (read before changing)

There is one rule: **does the take's `channel_mode` already have an authoritative source?**
The authority is recorded explicitly by `crate::channel_decision::ChannelDecisionRecord`: an
explicit user setting (`crate::channel_decision::ORIGIN_USER`) is respected, and without an
authoritative record the policy applies.

| Path | Uses the policy | Reason |
| --- | --- | --- |
| Media import (`import_audio_item` / `import_media_files_as_takes` / `add_clip_take_from_media`) | yes | files carry no channel semantics |
| `add_clip` (paste / new / duplicate) | yes | same |
| VocalShifter project / clipboard import | yes | the VS format has no channel field |
| Upgrade of v4 and older projects | yes | takes have no decision record |
| **REAPER import / clipboard / export** | **no** | REAPER has its own authoritative `CHANMODE` field |
| Take already decided with unchanged context | no | the record is authoritative, adopt it with zero decoding |

## Why the project version is no longer used

The old implementation used `project_file_version < 5` to decide "does this take have an
authoritative source". That was **one-shot**: a take that could not be decided at the moment
of opening stayed at `channel_mode = 0`; once the project was saved as v5 there was no second
chance, and 0 was respected as an "explicit user decision" forever. So "what was missed on the
first open is missed forever".

Now the verdict is stored together with its **context** (content fingerprint / policy
signature / consumed region) in `ChannelDecisionRecord`, so deciding is idempotent,
recoverable and re-runnable: a take that cannot be read is recorded as
`ChannelScanOutcome::Pending` and retried on the next open.

## Outside-the-lock convention

`precompute_decision` / `precompute_take_decision` **decode audio**, and callers must make
sure they are not called while holding the global timeline lock (on a slow or network disk it
can take hundreds of milliseconds, and that lock is the serialization point of every command
and UI poll). Inside the lock only the zero-cost `apply_resolution` may be called.

## `DecisionContext::for_take`

The signature comes from `opts`, not the policy: the container decoding budget is part of the
signature too. A short budget (import path) and a long budget (background scan) must produce
different contexts, otherwise a short-budget verdict would be taken as authoritative and the
re-decision skipped.

## `ChannelResolution`

Replaces the old `ChannelDecision` that only expressed "which mode to write". The decision
record is the carrier of "a missed detection is no longer permanent" and must be persisted
together with the mode, otherwise an unreadable take would be taken as "decided".

## `ChannelScanOutcome`

It is separate from `ChannelResolution` because they answer different questions: this enum
answers "why" (scan reports and logs), `ChannelResolution` answers "what to do" (write back
to the take).

`Pending` (unreadable this time: source missing / undecodable / channel count unknown /
incomplete coverage) is kept strictly apart from `MonoSource`: recording "unreadable" as
"mono" would make a missed detection permanently silent (the report would show "nothing to
do" instead of "I could not read it").

## `ChannelScanOutcome::resolution`

The policy master switch is checked first: with the policy off no verdict folds anything
(`scan_source` never returns `FakeStereo` when off, but this function must not depend on the
caller's ordering to be correct). With the policy off no record is written either: the user
turned the feature off and we must not leave "we have looked" traces in the project; otherwise
those takes would be taken as "decided" and skipped when the feature is turned on again.

## `precompute_decision`

This is the entry of paths **where the user is waiting**: import, paste, source replacement.
A non-WAV container must be decoded sequentially from the header to see second N (see
`crate::stereo_detect::DetectOptions::container_budget_sec`), so deciding a long source with a
long budget would pin the user in place for seconds.

So the default is `crate::stereo_detect::IMPORT_CONTAINER_BUDGET_SEC`. The short budget does
not buy "no decision", it buys "**this time the end may not be reached**": such sources return
`ChannelScanOutcome::Pending` and the background scan triggered afterwards completes them with
the full budget.

The record signature includes `container_budget_sec`, so a short-budget verdict
**naturally cannot** displace the background long-budget re-decision as authoritative (see
`DecisionContext::for_take`).

It used to inherit `ChannelImportPolicy::detect_options` (the long budget) implicitly, so the
main import paths never enjoyed the guard rails designed for low latency.

## `precompute_decisions_grouped`

Same semantics as calling `precompute_decision` one by one, but each source file is decoded
once. Batch import and batch creation commonly have many clips pointing at one source, and
per-item deciding would make the decoding volume grow linearly with the **number of
references**; batch users are waiting too, which is where decoding is least affordable to
waste.

## `scan_sources_grouped_with_opts`

The same source file is commonly referenced by many takes/clips with different (or equal)
consumed regions: vocal slices, several tracks on one backing track. Independent per-take
decisions would decode the same file repeatedly, and a whole-project scan or a v4 to v5
migration would scale with the **reference count**. After grouping, decoding and header or
fingerprint probing grow only with the **file count**; the semantics equal per-item
`scan_source` (each region is decided independently, results still pass through the
process-wide decision cache).

The result matches `requests` one to one. It also **decodes audio**, so callers must not hold
the global timeline lock.

## `apply_resolution`

Zero decoding and zero IO, safe under the lock. It reports "mode changed" and "record
changed" **separately** because their consequences differ: a mode change alters what is
heard (render/formant caches must be invalidated), a record change is only bookkeeping (no
invalidation and no undo step).

## `resolution_changes_mode`

Differs from "did any write happen": the decision record is internal bookkeeping, and its
appearance from nothing is not "one user edit", so it must **not** produce an undo step,
otherwise the user presses undo and sees "nothing changed". Only a real mode change (a change
in what is heard) deserves an undo point. It uses the same mode criterion as
`apply_resolution` but does **not** modify the take.

## `take_consumption_region`

The decision only covers the segment that is actually rendered/heard: when one file is cut
into several takes, a take may consume only the "not yet diverged" first half, and folding
that part to mono is lossless.

## `apply_policy_to_clips`

For VocalShifter project / clipboard import. REAPER import carries the authoritative
`CHANMODE` field and **must not** call this function.
