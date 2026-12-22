# channel_mode.rs

Source: `backend/hifishifter-kernel/src/channel_mode.rs`

Take-level channel mode and the single "source conditioning" implementation.

The channel mode is a **take-level** property, with values aligned to the REAPER `CHANMODE`
field (ReaTeam Doc, "State Chunk Definitions"):
`0 = normal, 1 = reverse stereo, 2 = mono (downmix), 3 = mono (left), 4 = mono (right)`.

Only this module defines the audible effect of a channel mode in the whole project. Offline
mixdown, offline single-clip rendering (playback) and the real-time engine share the same
semantics; the folding logic must not be duplicated anywhere else.

## `effective_mono`

Deliberately kept although it has no production caller: the live pitch-analysis path does
**not** condition by channel mode and only takes the channel mean (see the downmix in
`streaming_pitch`). But this function is the only authoritative implementation of the
channel-mode semantics (MonoLeft takes L, MonoRight takes R, the rest take the mean), belongs
to the same group as `effective_channels` / `condition_take_channels`, and has unit tests.
Deleting it would drop that layer of semantics, so it is kept on purpose rather than leaving
a misleading unused function behind.
