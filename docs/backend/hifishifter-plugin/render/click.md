# click.rs

Source: `backend/hifishifter-plugin/src/render/click.rs`

Block ledger of output seams: it turns "a click" from a subjective description into a decidable
log line.

## Why it exists

Every fix in rounds 18~22 was judged right or wrong by "the user listens again", because the
plugin had **no reading at all** of "is there a step in this block of output". The same symptom
was therefore attributed to different mechanisms again and again, and no change could be falsified.

The ledger does one thing: the audio thread records each block's **shape** into a fixed ring (all
atomics, no allocation, no locks), and a non-real-time thread scans it periodically and prints the
blocks whose step is "significantly larger than the neighborhood" as `[click]` lines. Each line
carries enough information to locate the event: which stream, which output source, which seam,
how many frames in the block are **not ours** (uncovered), whether the coverage edge falls inside
the block, and whether the host input had signal over that stretch.

With these five numbers, R1 (false silence) / R2 (fallback to empty input) / R3 (linear
crossfade) / R4 (first block passed through unchanged) / R5 (position jump) can be told apart
instead of guessed.

## Why the threshold is not judged on the audio thread

"Significant" is relative to the **neighborhood median**, and a median needs sorting and
buffering; both are forbidden on the audio thread. The audio thread only records raw readings and
leaves the judgement to a non-real-time thread (which can also fill in the context the judgement
needs).

## Constants

- Ring capacity 256: about 2.7 s of history at 48 kHz / 512 frames. The causes of steps (render
  catching up, seams, the start-of-playback window closing) appear in pairs within this scale; a
  longer history only produces more report lines.
- Absolute step threshold 0.25: a -12 dBFS single-sample jump almost never occurs naturally in
  music, and the ear hears it as a click. Smaller steps are covered by the relative threshold.
- Relative threshold: a step of a quiet passage may be only 0.05 in absolute terms but is still a
  full-scale jump relative to that passage's content; the user hears the click just as clearly.
- Maximum readings formatted per drain, raised from 8 to 32: the emitter now **merges
  same-class readings into one line** (`capture::log_click_report`), so "how many are formatted"
  no longer equals "how many extra log lines". Conversely 8 was too small: one UI timer tick
  can accumulate a dozen blocks, and the excess was marked "reported" and vanished forever. A
  diagnostic that silently swallows events is worse than none.
- Healthy band 0.5 ~ 2.0: normal music rarely exceeds +-6 dB of block-to-block RMS ratio at the
  10 ms scale, while a 20 ms equal-power transition (uncorrelated sides) drops 3 dB at the
  midpoint and, with phase cancellation, was measured to fall below 0.5. The band is +-6 dB so
  that real envelope events show up without counting ordinary note onsets and decays.
- Hole threshold -34 dB: music cannot naturally drop that much at the 10 ms scale, and the ear
  hears a "silence break". Stricter would miss holes that collapse to residual noise, looser would
  count ordinary breaths.

## `Seam::Edge` (coverage edge in the block)

It sounds almost like `FadeIn` (a signal replacement) but the mechanism is entirely different:
`FadeIn` is the **output source** changing (between Raw/Processed/pass-through), this one is the
coverage ownership **inside the same source** changing. Folding both into one `none` would make
problems such as "the coverage table claimed frames it should not" invisible in the readings; the
false hole of round 23 escaped one round of verification exactly like that.

## `ClickClass`

Why the class name is a standalone enum: every output line must be filterable by class (on site
people look at one class only: "did the source change" / "is there a hole"). If the class name were
spliced into the body, filtering would need string prefix matching, while the summary line (same
class merged into one line) needs the class on its own for counting. Both want the same fact, so
it should have one source. `ALL` exists because the emitter buckets by "class x attribution" and
looks the class name up by index when flushing; one table for index and name avoids a misaligned
"bucket 3 printed as step".

## `BlockSample`

- `rms`: besides the step, an energy reading is needed. A 20 ms equal-power transition **does not
  drop a step**: it stacks two uncorrelated signals by cos/sin, the waveform is sample-continuous,
  `max_step` is only about 0.01, yet it sounds like a clear "dip". Such an event only shows in the
  **envelope**: the RMS ratio of adjacent blocks leaving [0.5, 2] means the block's energy was
  replaced.
- `pos`: the ledger must record position. It used to record only "which block", but a block number
  converts to a time position only when **blocks strictly follow one another**. The host need not
  call back at continuous positions: prefetch jumps to the playhead, a loop wraps back, and
  playback starts with pre-roll. The same reading could then mean "that content was silent anyway"
  or "we never wrote any content"; those conclusions are opposite and could not be told apart on
  site, only by the user listening again. With the position in the ledger the readings can for the
  first time be read against the project timeline.

## `RecordedBlock::jump`

It matters more than `pos`: both the `max_step` and `envelope` criteria are **cross-block**
comparisons. When two blocks are not adjacent they do not measure the seam of one stretch of
audio, so every reported number is meaningless. With `jump`, "can this ledger be read in order"
becomes an assertable fact.

## `ClickLedger`

- `expected` per stream: the positions of two streams are two independent timelines; mixed
  together, "jump" would be true all the time.
- `drain_unreported`: driven by a periodic timer (about 100 ms). Without a cursor, one block would
  live 2.7 s in the ring and be printed hundreds of times, and the log would lose its value.

### Four classes, each answering a different question

Before, there was only the "significant step" class, so:

- **envelope events** (the 20 ms equal-power transition) are sample-continuous and `max_step` is
  only about 0.01, so nothing was reported; the user's "click" was **completely invisible** in the
  readings and we could only guess;
- the **source switch** itself is where the user hears the click, yet the "suspicious" filter kept
  it out; it only appeared if it happened to produce a large step as well.

Now: `switch` is emitted unconditionally (a playback should have very few), `envelope` looks at the
energy ratio of adjacent blocks, `step` keeps the original step criterion, and `hole` catches
"previous block had signal, this one collapsed to almost zero", which is the user's "silence break".

### Why `hole` must exist

`envelope_ratio` gives up at `rms <= 1e-5` (no ratio exists for an all-zero block), and
`is_suspicious` only looks at steps inside the block (the `max_step` of an all-zero block is
exactly 0). So **the real hole is exactly the one class that cannot be seen**: a block of pure zeros
enters neither `step` nor `envelope`. The deadlock of two earlier rounds, "readings all green, ears
hear a hole", lacked precisely this class of reading.

### Readings, not conclusions

Each reading carries `blamed` (see `blames_us`). **Only** "this block contains frames that are not
ours" is something the ledger can prove itself. The level follows from it: with evidence it is
raised to WARN, the rest stays at DEBUG. This split is the precondition for the ledger staying in
the log for the long term: a 30-second render on site produced more than 200 readings of this kind,
and when all are printed at WARN the real fault becomes invisible.

## `blames_us`

Why only these two bits: the ledger measures the **output waveform** and has no "standard answer"
for the content. A swell may be the music taking a breath or us switching to the wrong source, and
the waveform alone never separates them. The only fact that separates them is **coverage**:
`uncovered > 0` (frames in this block were not written by us) and `edge` (a coverage edge falls in
the block: host original and processed result flip inside it). Only we can cause these two.

Why all other readings are never raised to WARN: a 30-second render on site had 182 `envelope`
and 30 `step` readings, all of them **normal musical dynamics** outside the 0.5~2.0 healthy band.
Treating "the content moves" as "we made an error" would take the WARN channel's search value away,
and it is the only channel that people look at on site.

## `envelope_ratio` / `previous_peak`

The real-time stream and the prefetch stream describe two stretches of time that are not adjacent.
Comparing them gives a ratio without meaning that would fall outside the healthy band every time
and report every block once; across streams it would also read "the other stream just finished" as
a hole. Both are therefore restricted to the same stream.

## `format_body`

Why every field is printed: when investigating "what was this click", the readings each rule out a
mechanism:

- `seam` not `none` => a **source switch** (R3/R4), not a coverage problem;
- `uncovered` > 0 and `edge=true` => the coverage edge falls in the block => coverage semantics
  (R1/R2);
- `input_peak` about 0 and `uncovered` > 0 => the fallback target itself is empty (R2);
- `first_of_stream` => first block (R4);
- the difference between `pos` and `corr` => position jump (R5).

The position is placed at the start of the line because `block=` is only a sequence number that
matches project time only for strictly adjacent blocks; the first question of readers on site and
afterwards is "where was this".

## Tests

- `hole` test: the step criterion sees `max_step` exactly 0 for an all-zero block and the envelope
  criterion gives up at `rms <= 1e-5`, so "a real silence break" would be the only invisible class
  in the ledger, and it is exactly the symptom the user reported again and again.
- Absolute-threshold test: no `seam` is set, or it would be classed `switch` (always printed); the
  test pins the `step` criterion itself. Every line starts with the event class, or a log line could
  not say whether it was a step, an envelope event or a source switch. Position and continuation
  are on every line, or `block=` could not be converted to time ("which second of the project").
- Position/continuation test: `max_step` / `envelope` are cross-block comparisons, so the ledger
  being readable in order must itself be an assertable fact.
- Source-switch test: the old ledger had only the "significant step" criterion, and a 20 ms
  equal-power transition is sample-continuous (`max_step` about 0.01), so nothing was reported; the
  user's click was invisible and every fix was judged by "listen again".
- Envelope test: both sides of an equal-power mix are continuous with `max_step` about 0.01, but the
  energy halves at the midpoint, which sounds like a "dip"; only the RMS ratio catches it.
- WARN-attribution test: the ledger cannot tell "the music took a breath" from "we switched to the
  wrong source"; only coverage (`uncovered > 0` and `edge`) can. A 30-second render on site has more
  than 200 `envelope` / `step` readings, all normal dynamics; once these entered WARN, the real
  faults would be invisible.
