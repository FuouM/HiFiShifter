# vibratoSeed.ts

Source: `frontend/src/features/vibrato/vibratoSeed.ts`

Deterministic seed for irregularity.

## Why it is needed

Irregularity uses value noise to jitter phase and depth (see `vibratoCurve.ts`), and the noise must be **deterministic**: preview and commit must be identical frame by frame, otherwise the waveform jumps at the instant of release.

## Why it is a preset field

The seed used to be derived from the preset id — the user could only accept "how the preset happens to wobble". Once it became the `VibratoPreset.seed` field, the dice button in the manager can change the pattern; and it is still a deterministic number, so every render / audition / commit of the same preset is identical frame by frame.

## Why not random numbers

`Math.random()` would give a different pattern on every frame of the same drag (preview flicker), and would also make the constraint "preview matches commit" impossible to hold.
