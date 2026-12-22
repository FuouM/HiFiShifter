# media.rs

Source: `backend/hifishifter-kernel/src/media.rs`

Media-file (audio + video container) support via Symphonia. Both audio-only files and audio
tracks embedded in video containers are decoded with Symphonia. The registry additionally
registers the FDK AAC and libopus adapters so AAC-HE / Opus media decode through those codecs.

## `AUDIO_EXTENSIONS`

Why it must match the frontend: folder import (`crate::folder_scan`) and drag-and-drop admission
both filter by extension first, and the filtered paths are then handed to the import flow. If
this list is wider than the frontend's, users "import an unknown format and then fail"; if it is
narrower, files that can be dragged in the file browser get missed when dragging a folder. The
frontend `fileBrowser/fileKinds.ts` is the single source, and the app-side
`media_extensions_match_frontend` test reads its source and compares.

MIDI is not in the list: it goes through a separate import dialog, and pushing it into the same
batch pipeline would introduce half-configured states.

## WAV fast path (hound)

Why the media layer also needs a hound branch: symphonia's RIFF parser treats a file whose RIFF
length is 2 bytes shorter than the real length as a hard error. It takes `riff_len - 4` as the
parent chunk length, while `fmt ` (18 bytes) plus the `data` size is exactly 2 more, so when it
reads `data` it concludes `riff: chunk length exceeds parent (list) chunk length`. All WAVs
exported by VocalShifter have this header (measured: 48 kHz / stereo / float32, RIFF length =
file length - 10).

Why the symptom is "can import and play, just cannot analyze": hound has long been used by
`audio_utils` and the app's audio engine as a WAV fast path (try hound first, fall back to
symphonia), while this entry (media) only had symphonia. The same file therefore forks: import /
preview / render work, while waveform mirroring (`hfspeaks_v2`) and pitch analysis
(`streaming_pitch`) fail entirely; the inevitable result of three places each writing a decoder.

The fix: move the tolerance into the media layer. All media reads go out from here, WAVs always
try hound first (it reads in blocks, so the working set depends only on block length), and
symphonia is the fallback when hound cannot open the file or does not know the format.

## `visit_media_audio_windows`

Why it is needed: Symphonia's per-packet decode does not guarantee random access; to compare
the left and right channels at "minute 4" it can only decode from the file start to minute 4.
But decoding and retaining are two different things: this function retains only the frames
covered by the windows (by default 12 segments of 0.25 s) and drops the other frames it passes
as soon as they are decoded, so memory use is independent of file length.

It replaces the defect "non-WAV material can only look at the first 3 seconds of the file": the
container decision can now also cover the head and the tail of the consumed range, not just the
beginning.

## `visit_media_audio_windows_by_seek`

Why classification can be inexact, and how it is contained: lossy codecs can only decode from a
key frame, and seek has Coarse semantics (best effort near the requested point). The first
frame obtained after a seek may therefore be earlier or later than the requested window start.
The function aligns by the actual timestamp reported by
`symphonia::core::formats::SeekedTo::actual_ts`: it collects only from the first frame at or
after the window start and stops at once after passing the window end.

The caller judges "is the actual start later than the allowed range" to decide whether to drop
the window: audio decisions prefer to look at a little less (a conservative conclusion) and
must never pass off misaligned audio as the target position. The returned `Vec<Option<u64>>`
holds each window's actual start frame (`None` = not obtained), aligned one to one with
`windows`.

When the number of windows is far smaller than the file length (the default 12 windows of
0.25 s versus half an hour of audio), this saves several orders of magnitude of decoding.
