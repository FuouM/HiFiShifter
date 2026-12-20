# transport.rs

Source: `backend/hifishifter-plugin/src/render/transport.rs`

Host playback clock published by the real-time callback; the GUI reads the approximately latest
block and `process` only performs atomic writes.

The module answers three questions: where the host is (`position`), whether it is playing
(`playing`), and **who gave this reading** (`provenance`). The third was added in the latest round
and is the real reason bug reports like "the cursor froze" kept recurring: without it "reading is
0", "sampling stalled" and "host refused sampling" look identical in logs and every time had to be
inferred backwards from symptoms. Now every reading can be attributed to a source and an age.

## Constants

- `HOST_READING_STALE_MS` (150 ms): the host sample and the audio block are two sources, the former
  at 30 Hz from the host main thread, the latter once per block from the audio thread. Whichever is
  newer wins, but "newer" must be decidable, and `host_valid` is a latch that is only ever set: after
  one successful sample it would pin the audio thread's live reading **forever**. The field symptom
  was "the cursor stays put, the offset grows", and an occasional frame jumping back to the real
  position ("random flash"). The host ticks at ~30 Hz (33 ms); 150 ms is 4~5 periods, enough to
  tolerate scheduling jitter and far shorter than a drift the user would notice.
- `MAX_PLAUSIBLE_ADVANCE_SEC` (0.5 s): the field symptom was "the cursor is normal most of the
  time, occasionally jumps about 1.4 s past the normal position and back". 1.4 s is far larger than
  a host tick (33 ms) or an audio block (10 ms); it is an **impossible value**, and we used to take it
  at face value so the UI drew it faithfully. 0.5 s leaves 15x margin: real fast advance (high-speed
  playback) never crosses it in one tick.
- `HOST_STALE_BLOCKS` (about 8 blocks, 85 ms at 48 kHz / 512 frames): the audio thread must not read
  the wall clock (real-time discipline), so its progress can only be expressed in its own block
  number. The host sample records the block number at that moment; if the block number has gone
  too far, the host sample has fallen behind the audio and the audio wins.
- `SEEK_TTL_MS` (1 s): ARA says playback requests are "typically scheduled and executed with some
  delay" (`ARAInterface.h:2157-2161`), and a 250 ms wait mostly measured too short. 1 s covers one
  host model callback and is short enough that a user does not think the plugin hung when the host
  refuses to seek.
- `SEEK_SETTLE_EPS_SEC` (0.25 s): host seek precision is sample-level, so a real landing gives a
  difference near 0, while the old position before the jump is usually far away. 0.25 s tolerates one
  tick of jitter in playback sampling without mistaking "host still in place" for landed.
- `PREFETCH_PLAYING_STALE_MS`: the `kPlaying` of prefetch blocks has the same source as realtime
  blocks, but **blocks stop**: after the host stops there are no more prefetch blocks and the last
  one's flag stays true. Without a bound the cursor keeps drifting at 1x after stop, which is
  another kind of "lying" we want to eliminate.

## `Provenance`

"The position is 0" has four unrelated meanings: the host really is at 0 s, the host was never
sampled, the host sample expired, and we just requested a seek. All four are drawn as the same
vertical line in the UI; only the source separates them.

## `TransportView`

All fields are returned together because reading them separately lets another thread advance state
between reads, so a contradictory combination such as "position 31.2, source host, age 400 ms"
would be drawn. One struct read at once always yields a self-consistent snapshot.

`sample_seq`: push and poll are **two channels with one semantics**; the same reading may arrive
first by push and then by poll (or the reverse). Before, only polling carried `_transportEpoch`, so
push had no out-of-order criterion and a late old reading dragged the cursor back. The number is
assigned when the reading is produced, and both channels share one monotonic quantity, so there is
one out-of-order criterion.

`to_json` (push payload): why it must carry `ok`: the payload used to have no `ok` field while the
first line of the frontend reducer is `if (!payload.ok) { return; }`, so the so-called "50 Hz
round-trip-free push" **never took effect** and the plugin form had only the 400 ms poll (the
fingerprint is `[playhead] samples: gap_p95=402ms` in the logs). Worse, the test fixture invented
`ok: true` itself, so tests were green: **the test double was more "correct" than the production
payload and covered the defect completely**. Why `target` is always `None`: the plugin has no
"window waiting for render"; rendering does not change the host position, so the "engine waits in
place" tier does not exist (see `waiting_for_render` in the reducer).

## `TransportClock` fields

- `last_known`: the **last known position** (written by host samples and audio blocks). `Stale`
  reads it instead of 0. It cannot read `position`, which is written only in realtime blocks; a
  playback that only happens on the host side (an editor instance does not process audio) would
  leave it at 0 forever and the UI would erase the "last seek".
- prefetch playing flag: the **playing flag** is faithful in prefetch blocks (same source as
  realtime) while the **position** is not (it is render progress and leads the playhead by design).
  So prefetch can cast only this one vote.
- `capture_hold`: the host sample channel and the Capture channel are two independent sources;
  suppressing only the Capture position still lets `observe_transport` draw 60.000 s in the UI.
  Hold is an explicit state so `read_view_at` returns "frozen at the last position" even when both
  channels are fresh.
- `sample_failures`: revoked authorization, a stale project pointer and a host thread that does not
  pump all make `sample()` return `Err`, and the call site used to swallow it. Without the count,
  "the cursor does not move" and "we never read" are identical in the log.
- `last_block_frames` / `last_block_rate`: "how long can the playing flag live" must be decided by
  the **host's own block length**: 1024 @48k is 21 ms, 8192 @44.1k is 186 ms. A constant would
  declare a stop too early on long-block hosts and let the cursor walk too far after stop on
  short-block hosts.
- `parked_bits` / `parked_valid`: VEGAS sends a few `kPlaying=0` blocks with positions 30 seconds
  away when stopping (measured 67.0 / 70.83 / 75.25 / 79.125 s while the real position was only
  9.75~18.6 s). The criterion is "two consecutive readings agree", so the previous stopped reading
  must be remembered.

## `publish_host` / `observe`

- Diagnose only: the impossible advance is recorded because it is the only direct evidence of "the
  cursor occasionally jumps 1.4 s and back", and we do not even know whether it comes from the host
  or from ourselves. No correction here: correcting would hide the real cause and alter legal fast
  seeks too.
- Settle the seek first: the host-reported position is the "landed" criterion; once it falls near
  the target, our optimistic value retires and everything after is host reading.
- Read the block number before publishing the position: a concurrent audio block can only make the
  host reading look **older**, never newer, so the criterion is biased toward the audio thread (the
  safe direction).
- `note_sample_failure`: the log goes through a rate limiter because sampling is a 30-50 Hz path;
  once the host refuses persistently, no limiter means flooding, while with one a single line says
  "since when and how many times".
- `observe` takes the neutral `BlockContext`: this channel records "what the host gave in this
  block", independent of VST3 or CLAP. It used to take VST3's `ProcessContext` directly, so only the
  VST3 shell could call it; CLAP had no such channel, hence "cursor does not follow during playback"
  (it was fine during capture because that path goes through `publish_capture_block`). Status bits
  are now decoded once in `BlockContext::from_vst3`.

## `observe_prefetch_playing`

This is not "relaxing the discipline": the position of a prefetch block is render progress (about
1~1.5 s ahead of the playhead), but its `kPlaying` bit has the same source as realtime blocks. After
splitting the two, the boolean fact "the host is playing" finally has a source in the ARA form, and
that is the only vote the editor instance lacked.

## `publish_capture_block`

It must enter the TransportClock because with Event FX capture the host `kPlaying` is often 0 while
capture still advances block by block; if this clock is not published, the frontend can only read the
5 Hz capture snapshot and the band and cursor stutter. The offline pass is the same. Capture
position is also a "known position": after hold/stop falls back to `last_known`, the cursor should
stay on the local timeline and not jump back to the host pre-roll 60 s.

`hold_capture` is not "do not update": the host sample channel still writes `host_pose` and as long
as it is fresh `read_view_at` draws it, so hold must short-circuit both channels on the read side.
Offline blocks can be very long (6 s) and cannot be judged expired with the realtime TTL; the pass
ends with an explicit `clear_capture`.

## `request_seek`

Why the optimistic value goes into the authority: the frontend already has three "I think" states
(in-flight request table, transport epoch, local write time); each is right alone and they
contradict each other together. Whether a seek has landed is a **host** fact observable only in this
layer; put here, the frontend can copy the reading. The playing flag at request time is snapshotted:
a seek while stopped must not make the cursor start moving.

## `diagnostics`

Reports "who is currently used": the two causes of "the cursor does not follow" (host sampling
stalled / audio blocks stalled) are completely separable on these two counters, so the user need not
describe symptoms.

## `note_block_length` / `block_playing_ttl_ms`

`ProcessContext` carries no frame count (a field of `ProcessData`) and the signature of `update` is
used by eight tests, so a separate entry gives the criterion "how long the playing flag lives" one
clear write point.

The lifetime is 4x the block length clamped to `[200 ms, 1000 ms]`. Why a multiple of the block
length: during playback `process()` arrives at the buffer rate, so "how long without a new block" is
"how long without audio". 1024 @48k -> 21 ms -> 200 ms (floor); 8192 @44.1k -> 186 ms -> 744 ms.
The floor: host scheduling jitter and a preempted editor thread can double the gap between blocks;
200 ms absorbs that and is short enough that nobody perceives "still walking after stop". The
ceiling: offline/prefetch blocks may be seconds long, but their playing flag is not written here
(`observe_transport` lets only realtime blocks write); the ceiling is defensive.

## `parked_position_is_plausible`

Why not adopt everything: measured VEGAS sends several `kPlaying=0` blocks when stopping, with
positions 67.0 / 70.83 / 75.25 / 79.125 s while the real position was 9.75~18.6 s, and their
`projectTimeMusic` is frozen too. Adopting them makes the cursor jump 30 s ahead and back at the
next playback, which the user reported as "the cursor flashes to a later position, then flashes
back". Why "two agree" instead of an amplitude threshold: a legal `kPlaying=0` position is one of two
kinds: staying in place (equal to the last reading) or a user seek (jumps far, but **two consecutive
readings agree**), while VEGAS's fake positions differ **every time it stops**. "Two agree" separates
the kinds and needs no host-specific constant.

## `update`

- Trust domain of the position: blocks with `kPlaying == 1` need no criterion (the position is the
  real transport position, legal seeks included); only `kPlaying == 0` blocks must explain "why it is
  here".
- Why the first reading is adopted unconditionally: with no earlier reading, the question "why is it
  here" does not exist; it is the reference point. Otherwise "host parked at a position, plugin just
  installed" would throw away the real position as a fake reading (cursor at 0 while the host is at 2 s).
- The block number is the sole expression of "which block the audio reached" (see `HOST_STALE_BLOCKS`).
- An unusable tempo/time signature never overwrites the last valid value: a host that omits the time
  signature in some blocks has not set it to 0/0.
- Single instance stop: clears only this instance's audio-block vote. The host sample belongs to the
  **host transport**; other instances may still play, so it must not be altered here.

## `tempo` / `time_signature` / `has_reading`

`Option` instead of a default 4/4: "the host did not tell us" and "the host says 4/4" are different;
the former keeps the previous reading (or falls back to user settings), the latter shows 4/4.
`has_reading` cannot be replaced by the return of `read()`: `read()` gives (0.0, false) both for
"host at 0 s, not playing" and "host never sent a context". For display they are the same, but for
the **yield decision** they differ completely: the former can judge "did the host move", the latter
cannot; treating "no reading yet" as "host did not move" makes the probe misjudge every time and
wait a whole probe window for nothing.

## `host_is_fresh_at`

Why not "ever read": `host_valid` is only ever set. As the authority, one successful sample would
pin the audio thread's real-time reading forever: the cursor stalls, the offset grows, and when the
host occasionally calls back it jumps back to the real position ("random flash").

## `read_view_at`

- The playing flag needs a lifetime: `kPlaying` is the value written by the **last block**, and a
  host may simply stop calling back when it stops (VEGAS: the log shows `playback_stops: 0`,
  `last_playing: true`, `position_age_ms: 1208`). Without a lifetime the latch stays true forever and
  the frontend extrapolates at 1x; the user sees "after stop the cursor still walks a little".
  Why "callback stalled" is stronger than "position unchanged": during playback `process()` arrives
  at the buffer rate, so **there is no legal multi-second gap**, while "position unchanged" has
  legal counter-examples (host pre-roll, block-boundary quantization). So: stalled callback => judged
  stopped; frozen position with callbacks still arriving => freeze only the cursor, do not judge
  stopped.
- The playing flag is the **union** and the position comes from the host: the two answer different
  questions. Only the host knows the position precisely, and "is playing" is true if **any** source
  says so. Why not take the flag of the "fresh" one: an editor instance does not process audio, its
  block flag stays false (or at the last block value), and the host sample on it has often just
  expired, so "the host says playing but the cursor is frozen", which the user sees as "stuck for a
  while after the seek lands". Being wrong the other way once (host already stopped, we advance a few
  more milliseconds) costs much less: the next sample corrects the position, while "not walking when
  it should" is a visible stutter.
- Prefetch is only a fallback: when the host sample is fresh and says "stop" it is stopped; a
  prefetch flag with a 300 ms leftover must not revive it.
- Expired playing flag => this tier is really `Stale`: the position can keep using the last known
  value (the host may just have paused callbacks) but "playing" no longer holds; the provenance
  honestly degrades so readers know it is not a fresh reading. In the old implementation
  `Provenance::Stale` and its two guards were dead code; with a lifetime for the flag, "blocks exist
  but have stopped" must be its own tier: position may stay, flag must be false.
- `read_view`: why not keep the two return values: that is exactly the shape in which contradictory
  combinations such as "position from the host, playing flag from the audio thread" could appear.
  One struct, one moment, one snapshot.
