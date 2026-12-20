# stereo_detect.rs

Source: `backend/hifishifter-kernel/src/stereo_detect.rs`

Fake-stereo (L/R effectively identical) detection and memoization of the verdicts.

Background: a true stereo source makes the renderer run the whole processor chain once per
channel (the channel fan-out in `pitch_editing.rs`), doubling the cost. A lot of vocal material
is mono content mixed down to two channels ("fake stereo"): both channels are identical sample
by sample, so folding to mono sounds exactly the same and costs half as much.

This module is the only place in the project that defines the semantics of "L/R identical".
Callers consume `ChannelVerdict` only and must not re-implement the comparison elsewhere.

## `DetectOptions::container_budget_sec`

Total decode budget (seconds) for non-WAV containers. WAV can seek per window, so its cost is
proportional to the number of windows. Containers have two retrieval paths; the budget is an
upper bound on "how much decoding we are willing to pay" on both, but it measures different
things:

- **seek sampling** (preferred, `analyze_container_regions_by_seek`): cost is about
  windows x (window length + warm-up), independent of file length. The budget limits the total
  decode amount, so even half-hour material can be covered end to end within it;
- **sequential single-pass decode** (fallback): Symphonia's packet decoding does not guarantee
  random access, so seeing "second N" requires decoding from the file start to second N. Here the
  budget limits the reachable position; windows beyond it are not harvested.

On either path, incomplete coverage only ever results in `Unknown` (not cached, not
authoritative), leaving the region to a later scan with a larger budget.

The budget must be part of `DetectOptions::signature`: different budgets cover different
regions, so conclusions cannot substitute for each other. This also guarantees a short-budget
verdict from import never replaces a long-budget verdict from a scan: their signatures differ,
so neither the cache nor the verdict archive can hit by mistake.

## `DEFAULT_CONTAINER_BUDGET_SEC`

Covers 30 minutes: vocal / backing material is rarely longer. With seek sampling, the 12 default
windows need only a few seconds of decoding regardless of file length; even when falling back to
the sequential path, decoding 30 minutes of audio only happens on a background thread.

## `IMPORT_CONTAINER_BUDGET_SEC`

For paths where the user is waiting (import). Import is a synchronous path on the command
thread and must not block the user on a nice-to-have fold. The value is still enough for seek
sampling to cover the full length (12 default windows need only seconds of decoding), so long
material can usually be decided on the spot. Only with a very large window count, or a container
that cannot seek, is the result "pending"; the background scan started after import then decides
it with the full budget. The user sees the same result, only a little later.

## `DEFAULT_TOLERANCE`

1% of full scale (about -40 dBFS). The question is "would folding change what is heard", not
"are the two channels bit-identical". Lossy codecs (especially mp3 joint stereo M/S
quantization residue) leave small L/R differences after decoding, typically 0.1% to 1%. A
tolerance that is too strict classifies much material whose content is actually identical as
true stereo, showing up as "should have folded but did not". 1% is a conservative value that
covers this residue; true stereo differs by orders of magnitude more and is not folded by
mistake.

## `DiffAcc`

The rule is per-frame absolute difference <= tolerance; any frame over tolerance vetoes (the safe
side: better not to optimize than to fold true stereo by mistake). Besides the frame count it
accumulates the number of frames over tolerance and the maximum absolute difference. These form
the diagnostic evidence in `VerdictDetail` and are the only basis for a user deciding whether to
relax the tolerance.

## `VerdictDetail`

For `TrueStereo`, the evidence (excess sample count / maximum difference) is the only basis for
tuning the tolerance: "how much it differs and in how many samples" is far more useful than a
bare "not fake stereo". The evidence goes into the verdict cache together with the verdict, so it
is also available on a cache hit.

## `analyze_interleaved`

Decides whether L/R of interleaved PCM match within tolerance. `pcm` should be the interleaved
samples of the region actually consumed (not the whole file): the verdict is only responsible for
that region, which matches what rendering and listening use.

Windows spread evenly over the region and both the first and last window lie inside it, so
material that is "identical at the start, diverging at the end" is not missed.

No short-circuiting: all sampling windows are scanned. The verdict needs displayable evidence
(how many samples differ and by what magnitude), not a boolean. At the default sample volume
(3 seconds of audio) the comparison cost is negligible next to decoding, and short-circuiting
would reduce the diagnostics to "the first excess sample".

Why it is test-only: both production paths need to accumulate evidence across several decode
buffers (WAV per-window seek, container streaming harvest), so they call `compare_frames` +
`finalize` directly. This function is the combination of those two steps over a single buffer,
used by tests to assert the semantics of a whole-region verdict. It is kept instead of writing
one copy per test so the combination under test matches production.

## `VerdictKey`

- **must contain the content fingerprint**: `mtime` has one-second resolution, and replacing the
  file with a same-size one within the same second would cause a false hit (the render hash of
  `synth_clip_cache` has the same protection);
- **must contain the policy signature**: after the user changes window / tolerance, old
  verdicts must be invalidated;
- **must contain the region**: a verdict is only responsible for the given region. A file that is
  "identical in the first second, diverging afterwards" is fake stereo for a narrow region and
  true stereo for the whole file; the two conclusions cannot substitute for each other.

## `VERDICT_CACHE_CAPACITY`

When exceeded, the cache is cleared wholesale: the detection cost is far below the complexity of
maintaining an LRU, and entries are small. It avoids unbounded growth in long sessions.

## `verdict_cache_test_lock`

The cache is a process-wide singleton, and the verdict cache tests assert in a "clear -> insert
-> query" pattern. When run in parallel, one test's clear eats the entries another just wrote
(sporadic "original key still hits" failures). Taking the same process-wide mutex is enough and
does not affect parallelism-sensitive decode tests.

## `verdict_for_regions`

Batch detection for several consumed regions of the same file (the I/O de-duplication entry for
the scan / migration hot path).

Semantics are exactly the same as calling `verdict_for_file` per region: the same window
sampling, tolerance and budget cap, and the results pass through the process-wide verdict cache
as well (hit entries are used directly). Only the I/O organization differs:

- WAV: opened once, seek per region (previously one open per region);
- non-WAV: Symphonia sequential decoding is done once and windows are harvested on the way
  (previously only the first 3 seconds of the file could be seen, see
  `analyze_other_container_regions`);
- head probe and content fingerprint (the raw material of the cache key) are done once per file
  (previously once per region; the fingerprint reads head + tail, so in a batch that is pure
  duplicate I/O).

Missing fingerprint means no caching: when the fingerprint cannot be read (file in use / read
error midway) the cache must not be used with a `fingerprint: None` key. If the rest of the key
(path / region / policy) is identical and the file has been replaced, the old verdict would
be hit by mistake; the fingerprint field exists precisely to guard against "file replaced under
the same path". The batch is still decoded and decided in full, it just does not read or write
the cache.

The return value corresponds one to one with `regions`.

## `analyze_wav_regions`

Returns `None` when this WAV is not in a sample format hound can read (8-bit int, 64-bit float,
or a container other than WAV behind a .wav extension). The caller then falls back to the
Symphonia path. Returning `Unknown` here would silently mark such material "unreadable" and
retry forever, although Symphonia can read it perfectly well.

## `analyze_wav_region`

Direction on read failure: when a seek / read fails midway, windows already compared are not
discarded, but incomplete coverage may only yield `TrueStereo` (see `degrade_incomplete`).
Folding is an irreversible loss of what is heard; when "not everything was seen", the
conservative direction is always "do not fold".

## `analyze_other_container_regions`

Non-WAV containers: **two-tier retrieval, one shared detection**.

Why not "prefix decoding". The old implementation only decoded the contiguous prefix from the
file start up to each region's needs, and capped it at `window_sec x window_count` (3 seconds by
default). That has two hard flaws and was the main cause of "should have been judged fake stereo
but was not":

1. A region starting later than 3 seconds gets no verdict at all. Any take cut from the middle
   (trim / split / cross-clip paste, the norm for vocal slices) could **never** be decided for
   non-WAV sources;
2. A region starting earlier than 3 seconds only sees the first 3 seconds. But "a stereo intro
   followed by mono body" is exactly the most typical shape of fake stereo, so looking only at the
   beginning inevitably decides true stereo.

How it works now (two tiers). Both start from the **same window plan** (each region uses the
same `sample_windows` as the WAV path, with first and last windows anchored inside the region);
they differ only in how the audio covered by the windows is fetched:

1. **seek sampling** (`analyze_container_regions_by_seek`, preferred): seek to the neighborhood
   of each window and decode briefly. Cost is proportional to the **number of windows** and
   independent of file length, so long material can be covered end to end. A misplaced landing
   point or a container without seek support voids the whole path;
2. **sequential single-pass decode** (fallback): decode up to the end of the last window and
   harvest on the way, discarding the other frames. Cost is proportional to **file length** and
   limited by `DetectOptions::container_budget_sec`.

The harvested results of both paths go to the same `aggregate_region_windows`, so how data is
fetched never leaks into how it is judged.

Direction when coverage is insufficient: with an insufficient budget (sequential path) or a file
shorter than its header claims, some windows cannot be harvested, coverage is incomplete, and
only `TrueStereo` may be reported (see `degrade_incomplete`). Folding is an irreversible loss, so
"not fully seen" never folds.

Why group by file: the same source file being referenced by several takes with different regions
is the norm (vocal slices, several tracks referencing one backing track). Decoding per take would
scale the decode volume of one whole-project scan linearly with the number of references; after
grouping, decode volume is proportional to the **number of files**.

## `plan_container_regions`

`budget_frames` is the **reachable upper bound** (not the total budget). The sequential path uses
it as "how far it is worth decoding", so it passes the real decode budget; the seek path has no
position limit and passes `u64::MAX` (the caller accounts for the real total budget separately).

Truncation must be tracked per region: `was_truncated` only describes whether **that region
itself** lost windows. It must never be merged into a file-level flag that flows back to every
region: that would make "one unreadable region in the file" degrade **all other regions of the
same file**, showing up as some takes of the same file being folded and others not (the verdict
would depend on which other regions happen to be analyzed in the same batch).

## `aggregate_region_windows`

Used by both the sequential and the seek path, which guarantees that for the same harvested
result both paths reach the same conclusion. Degradation is per region: only when **this
region's** coverage is incomplete. Truncation of other regions of the same file is irrelevant;
the verdict must not depend on which other regions are analyzed in the same batch.

## `SEEK_PRIMING_SEC`

Lossy codecs need to decode some frames after a seek before they output correct samples (the mp3
bit reservoir and AAC overlap both require this). A margin keeps windows that "land somewhere
before the target" from being mistaken for fully covered.

## `seek_landing_within_tolerance`

A landing point is acceptable when it deviates at most one window length (requested start +
`align_tolerance`). It is a pure function so tests can pin the boundary semantics (exactly one
window length: accepted; more: voided).

## `analyze_container_regions_by_seek`

Prefers seek sampling for the verdict; returns `None` when it does not apply so the caller falls
back to the sequential path.

Why seek is both faster and more accurate: the sequential path has to decode up to the end of
the last window, so its cost is proportional to **file length**, and under a tight budget it can
only drop windows (dropping windows means incomplete coverage, so only `TrueStereo` may be
reported, and long material can never be folded). Seeking fixes the cost per window at "window
length + warm-up", independent of file length: the **total decode amount** of half-hour material
drops to a few seconds of audio, and `container_budget_sec` returns to its proper meaning, "how
much total decoding we are willing to pay". Long material gets a fully covered conclusion for the
first time.

All-or-nothing correctness gate: as soon as one window is missing, or one lands later than the
requested start by more than one window length, the whole path is discarded and the sequential
path takes over. This is not over-conservative: if some container's seek silently returns the
file head, a dozen windows would all sample the same audio, which is the thing this module most
needs to prevent (audio from the wrong position posing as the target position, misjudging true
stereo as foldable). Better to fall back to the slow but certain path.

Cost accounting: each window costs about window length + warm-up. If the budget does not cover
that, the path is not started; otherwise the "budget" would be meaningless and a configuration
with a maxed window count could turn one detection into hundreds of seeks.

Landing tolerance = one window length: coarse seek may land nearby, and sampling a neighboring
position has no real effect on the statistical "are L and R identical" decision; farther away
means sampling other audio.

## `degrade_incomplete`

When coverage is incomplete, only `TrueStereo` is a conclusion that **can be safely reported**.
Folding (treating L/R as identical, so mono) is an **irreversible loss of what is heard**: once
true stereo is folded it cannot come back. So "concluding without seeing everything" is only
allowed in the direction of "do not fold". Better to miss one optimization (`Unknown` is not
cached, and later scans retry with the full budget) than to fold audio that was never checked.

## `plan_region_windows`

Plans the harvest windows at **absolute frame positions** for one source-domain frame region;
returns `(window table, truncated)`. Windows come from the same `sample_windows` as the WAV path
(first and last windows anchored inside the region), then shifted to absolute frame positions.
Three rules:

- windows past `total_frames` are dropped (the file is shorter than its header claims);
- windows whose end exceeds `budget_frames` are dropped: Symphonia does not guarantee random
  access, seeing "second N" requires really decoding to second N, and the budget is the upper
  bound of the decode amount we are willing to pay;
- any drop sets `truncated`, and the caller then only reports `TrueStereo`.

It is a pure function so it can be tested: a wrongly computed window position would **silently
compare the wrong audio position** (the shape of the earlier `container_analysis_range` bug) and
must be pinned by unit tests.

## `read_window`

Why it must step by `channels`: WAV interleaved samples are `frame-major`, with `channels`
samples per frame. The old implementation read pairs sequentially, so for files with more than 2
channels it compared `(ch0, ch1)`, `(ch2, ch3)`, `(ch4, ch0)`, ... which is not "left vs right" at
all. The downstream code of this project (`channel_mode::effective_channels` /
`condition_take_channels`) only consumes the first two channels, so only those are inspected here,
matching rendering.

A short read (the file is actually shorter than its header) is not an error: what has been read
is still compared.
