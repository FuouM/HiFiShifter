# audio_session.rs

Source: `backend/src-tauri/src/platform/audio_session.rs`

System-level audio lifecycle on mobile (the audio session).

## Why this is not polish

The cpal 0.18 iOS backend never sets the `AVAudioSession` category (the whole crate has a
single `setActive(true)`, in `host/coreaudio/ios/session_event_manager.rs`). The system
therefore gives the app the default `.soloAmbient` category, which is cut off by the
silent switch and by the screen lock. The symptom is "headphones in, volume up, nothing
after locking the screen" with no error. Without setting a category mobile cannot count as
able to make sound.

## Current boundary

The desktop branch is a no-op (desktop has no "audio session"). The mobile branch needs
`objc2-av-foundation` (iOS) and `AudioManager` (Android), two native channels that must be
verified on real devices first (see gates P0-2 and P1-4 of the design document). Until
then only `report_pending` exists, so "why the silent switch kills the sound" has an
explicit log line instead of being a phenomenon to guess at.

## `Usage`

- `Playback`: iOS should set `AVAudioSessionCategoryPlayback`.
- `PlayAndRecord`: iOS should set `AVAudioSessionCategoryPlayAndRecord` and handle route
  changes, otherwise sound comes out of the earpiece after recording ends.

## `report_pending`

Why neither `todo!()` nor a silent no-op: the first would crash mobile at launch, the
second would leave "no sound after screen lock" without any clue. One warn line is the
only honest choice between them. It must also be visible in the diagnostic bundle: when a
user reports "no sound after lock", this line is the only evidence that the category was
never set.
