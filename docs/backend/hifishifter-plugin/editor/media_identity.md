# media_identity.rs

Source: `backend/hifishifter-plugin/src/editor/media_identity.rs`

The single criterion for clip media identity: which sample source to attach to a take this round.

## Why a separate module

"Why does this clip have no audio" used to be answered by six separate `or_else` chains, so the
same clip could get different conclusions on different paths while the user saw only "waiting for
the host to provide audio". The criterion is now one pure function so "which link won" can be
asserted, unit-tested and reported in diagnostics.

Invariant I2, monotonic identity: no round of display may lower the media identity of a clip; only
"not known to begin with" may be unknown. In the implementation this is the return order of
`choose_link`: with evidence from any link, `Link::None` is never returned.

## `choose_link`

`host_switched_take` has the highest priority: after the user switches the active take to another
file, ARA has not re-claimed it yet, and every link would give the samples of the previous take.
Attaching them would make the user hear content they did not select; a placeholder is better than
a wrong attachment.

`Pcm` comes after `Authorized`: the PCM link answers "can I render it now", not "is this the one
the user selected". When both agree the former is more reliable (it needs no host observation);
when they disagree the host observation wins, because that is the authority on which part the user
wants.

`Pcm` comes before `LastKnown`: `LastKnown` is only memory of the previous round, whereas `Pcm` can
be re-evaluated each round and can find the clip again even after it was rebuilt wholesale
(`ara-region-*` upgraded to `ara-item-*`). Memory can break; re-evaluation cannot.

## `PcmFacts`

It carries geometry and not only an id: a lone `source_path` is not enough for downstream to draw
the waveform or compute a duration, and "how long is this PCM and at what rate" is a fact we
already know; recomputing is more reliable than guessing again from host metadata.

`has_pcm` is separate from "knowing the identity": "we know which ARA source this clip uses" and
"we hold its samples this round" are two things. The host can revoke sample access at any time
without the identity disappearing. Collapsing them into one boolean would clear the identity of the
whole track in the round where access is revoked (the user sees "all clips waiting for audio").

`apply` writes only these items: source window, rate, name and channel mode are host geometry
provided by the manifest or the ARA mapping; this only fills the "which file is this sample" family
(the same boundary as `apply_take_media`).
