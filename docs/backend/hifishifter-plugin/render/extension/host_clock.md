# host_clock.rs

Source: `backend/hifishifter-plugin/src/render/extension/host_clock.rs`

HostClock maps the raw `ProcessContext` position onto the single plug-in local timeline. It
replaces the old `classify_domain_switch`, which mixed three things: coordinate domain,
transport session and position bookkeeping. The VEGAS Event FX domain switch happens exactly at
the kPlaying rising edge, where the three rules excluded each other and the domain switch was
skipped permanently. The responsibilities are now split:

* `TransportSession` answers "is this the same playback";
* `HostClock` answers "where on the local timeline is this block, and in which coordinate domain";
* `ProcessingPass` answers "is this an offline / frozen preview pass".

The module is a pure state machine: no host, no locks, no allocation. It can run on the audio
thread and be unit-tested without a host.

## Position trust is explicit

A first block that is "armed + not playing + absolute domain" no longer resolves straight to the
project domain; it enters `PendingAbsolute`. The position is still written into capture by raw
(a Track pre-roll must be kept) but it is not published (`position_trusted = false`,
`publish_deferred = true`). If the next block raises `kPlaying` and raw retreats, `choose_origin`
fixes the Event origin, the whole take is shifted and the discontinuous prefix is pruned; if raw
keeps advancing in the absolute domain, it resolves to Project and the pre-roll is kept as is.

So "guess a candidate in 0..5 s" no longer takes part in any decision: with insufficient evidence
the position is not publishable, and with sufficient evidence the origin comes from
`capture_origin_raw` plus the `projectTimeMusic` jump.

## `ClockDomain::PendingAbsolute`

VEGAS Event FX playback first sends an absolute-domain pre-roll block with `kPlaying = 0`, then
switches to the event-relative domain at the `kPlaying` rising edge. If the first block resolved
directly to Project, the pre-roll would be published as the body (field: the cursor jumped from
60.000 s to 0.750 s). The state only means "capture may write by raw, but the position is not
publishable"; it is not a guess.

## Constants

* `PendingAbsolute` is bounded because staying there forever would make the position never
  publishable. VEGAS pre-roll ends within 1 s in practice; if there is still no `kPlaying` after
  2 s it is a real project-domain stop (Track parked at the cursor) and must resolve to Project.
* The music retreat threshold is one beat: in the field an Event pre-roll `24414.06` went to a
  relative `1.50`, far above the threshold, while normal in-domain progress only moves forward.
  One beat separates "domain switch" from "block-edge quantization".
* `origin_valid` allows 4 beats of music-time error: `projectTimeMusic` and the sample position
  are separated by host block quantization and tempo mapping; 4 beats (2 s at 120 BPM) tolerate
  that and stay far below the gap between "project-level music time" and "in-event music time"
  (field: `28635` vs `1.5`).

## `origin_valid`

Validation is required because `eventOriginSamples` is copied with component state to another
Event. A stale `origin = 0` combined with project-level `projectTimeMusic` would pull the whole
take to project 0, which looks in the field like "starting from the host cursor". Both reading
forms are accepted: an absolute reading satisfies `raw >= origin` and predicts beats with
`(raw - origin) / rate * tempo / 60`; a relative reading satisfies `raw < origin` (raw is the
in-event offset) and uses `raw` itself. The stale-origin check rejects by "an order of magnitude
above the expected beats" rather than a fixed seconds cap, so very long Events stay legal.

## `choose_origin`

`previous_end - raw` is no longer used: pre-roll and body may be discontinuous to begin with
(field: 3248 frames apart), and that difference yields `origin - gap`, leaving a false hole at the
take start. There are now two kinds of evidence:

1. `capture_origin_raw`, the raw of the first authoritative block of this take (the pre-roll
   block). VEGAS reports the Event start in the pre-roll block, trusted when music time retreats.
2. Without a music retreat, the pre-roll block reports the host cursor, so
   origin = cursor - in-event offset.

## `ClockState::observe` notes

* A stale origin must be invalidated at the top: copy/paste of Event FX brings the previous
  event's origin, and if it always won, the whole take would be pulled to project 0.
* `PendingAbsolute` covers an armed, not-playing, absolute-domain first block, which can be a Track
  pre-roll (same domain, continuous) or an Event pre-roll (the next block falls back to the event
  domain).
* Resolution: retreat => Event; keep absolute => Project; still parked => keep waiting. The origin
  may be greater than the relative reading (the origin is absolute, raw is an in-event offset);
  it only has to be no later than the pre-roll block, else it is another event.
* Why `switched = false` when PendingAbsolute resolves to Project: PendingAbsolute is an
  unconfirmed project domain, not another ruler, and resolving it on the kPlaying rise is probe
  convergence, not a domain switch. `switched = true` would kill stream-level resync (the
  `!time_base_switch` criterion), so the ~5.3k-frame bookkeeping gap between the position counted
  in the VEGAS start window and the position after the host recovers would be judged a Gap: the
  take is sealed and split at the seam and the splice is a hard cut with a click (field
  2026-11-22 01:56, take 1: segments split at tape 32768). Probe convergence must preserve "the
  same performance". The probe-expiry branch has the same reason: no block is written while
  stopped (the session window is not open) and the next real start takes a new epoch, so no seek
  is masked.
* Cases 3-6 in order: same-event absolute -> relative with a continuous local position (the ruler
  changed, the position does not move; VEGAS starting mid-event reports absolute first, then
  relative); relative -> absolute; project/unknown -> event-relative (a huge "changed ruler"
  retreat, allowed only with a known origin, a kPlaying rise in the same Starting session, or a
  recorded pre-roll origin plus a music-time retreat; a plain Track FX seek has none of these);
  and a real seek (a jump without domain-switch evidence).
* Candidate resolution without history length: raw is already past the event start and reading it
  as absolute gives a smaller local position. A genuinely long event (relative reading > origin)
  and a mid-event start (absolute reading) look the same here and can only be told apart by
  `projectTimeMusic`; without music, the measured shape "host reports absolute first" is trusted.
* Session reset: `PendingAbsolute` is not an instance-level fact (it says "this playback is not
  resolved yet"); once the session breaks the evidence is void, otherwise the next playback would
  inherit dead, unpublishable state. The domain is kept for the same Event, Track stays Project,
  and an Event domain without an origin falls back to Unknown.
