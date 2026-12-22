# source.rs

Source: `backend/hifishifter-plugin/src/render/source.rs`

Reads source PCM inside the ARA authorized-callback scope; the reader never enters snapshots
or the audio thread.

## `SourcePcm`

The same material appears on two paths at once (the source read through ARA authorization and
the tape written by capture), and rendering, waveform and export all read it as `SourcePcm`.
Two definitions would let disciplines such as "did the coverage table follow the source" drift
between two crates, which is a direct source of "what you hear is not what you see". The
capture runtime therefore owns the single definition and this module only renames it.

## `source_content_stamp`

There is only one implementation because it has two readers that must agree:

- `EditorSession::refresh_source_fingerprints` writes it into the clip's
  `source_file_fingerprint`, which key assembly and render keys consume;
- source-publish deduplication (`DocumentSession::publish_source_pcm` /
  `publish_source_read_result`) judges whether "this re-read is the same content generation".

Two copies would drift: a missed deduplication silently loses a publish (late PCM never reaches
the screen), and a key mismatch makes a re-read void its own render version.

Only the first 4096 samples are hashed: the `version` contract is "the host always notifies
when content changes", and the sample hash only backs up "same generation, content rewritten in
place". This matches the existing convention of `refresh_source_fingerprints`, neither wider
nor narrower.

## `read_source_pcm`

### Why 44.1/48 kHz is no longer enforced

Host projects and material may be 88.2/96/176.4/192 kHz (common in mastering and post). The old
code returned `Unsupported` for them, so the plugin got **no region at all** and was silently
unusable. The read path is **offline** (not in the audio callback), and both downstream places
already resample: `mix_plain_regions` takes linear points by `source.sample_rate`, and the kernel
path uses `linear_resample_interleaved`. So only clearly unreasonable values are rejected here.

### Why only 1..=2 channels while `component_get_bus_info` advertises any channel count

Those are two different gates. The **bus** is the host's output routing (`copy_block` handles
wide buses: it writes only the first two channels and reports the rest as silent). The **source**
is PCM we read in, and the internal snapshot is always stereo (`PlaybackSnapshot` has only
left/right). Admitting multichannel material first requires a downmix policy (which channels map
to L/R), which is a **product decision**, not a missing `contains` bound. Until then it is
rejected explicitly: the caller writes the reason into `source_failures`, so the user sees "this
source was not read in" instead of receiving audio that silently kept only the first two
channels.
