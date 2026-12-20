# channel_decision.rs

Source: `backend/hifishifter-kernel/src/channel_decision.rs`

Take-level channel decision record: where a folding decision came from, what it concluded,
and whether the conclusion is still valid.

## Background

The v4 to v5 fake-stereo folding used the **project file version** as a proxy for "this take
has an authoritative channel source" (`project_file_version < 5`). The proxy has two hard
flaws:

1. It is one-shot: a take that could not be decided at the moment of opening stays at
   `channel_mode = 0`; once the project is saved as v5 there is no second chance, and 0 is
   respected forever as an "explicit user decision".
2. It cannot tell "decided, the verdict is true stereo" from "the file was never read".

This module replaces the proxy with an explicitly persisted record that answers "who decided
/ what was decided / is the verdict still valid". Folding then becomes an **idempotent,
recoverable, re-runnable** scan: a take that cannot be read stays `VERDICT_PENDING` and is
retried on the next open; a take set explicitly by the user carries `ORIGIN_USER` and is never
touched by the automatic scan.

The decision semantics (how L/R are compared) still converge solely in
`crate::stereo_detect`; this module only does the bookkeeping of "does this verdict still
count".

## `VERDICT_PENDING`

Kept strictly apart from "the verdict is mono": recording "unreadable" as "mono" would make a
missed detection permanently silent (the scan report would show "nothing to do" instead of "I
could not read it").

## `VERDICT_FORCED_MONO`

Recorded apart from `VERDICT_FAKE_STEREO`: the latter means "we looked at the content, L/R are
equal", the former "the user asked for unconditional folding". Mixing them would make the scan
report misstate the detection result.

## `ChannelDecisionRecord::chosen_mode`

The only credential that makes a user seal trustworthy: only a record of "what the user
chose" represents real intent (see `ChannelDecisionRecord::is_trusted_user_seal`).

An early version fabricated user seals in bulk at the load boundary from "no record" (without
this field). Those records represent nobody's choice and must be rescanned as "undecided".
Otherwise every **saved** project (project version >= 5, i.e. every project this program
writes) would be permanently immune to folding, and "scan fake stereo and convert" would do
nothing.

## `ChannelDecisionRecord::is_untrusted_user_seal`

A record marked "user decided" without a recorded choice can only come from that bulk
fabrication. It must be cleared as "undecided"; otherwise those takes are immune to folding
forever, and because every project this program writes is v5, the whole feature would be dead
for all saved projects.
