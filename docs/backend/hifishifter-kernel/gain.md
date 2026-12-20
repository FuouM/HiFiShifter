# gain.rs

Source: `backend/hifishifter-kernel/src/gain.rs`

Linear value range and layering semantics of Clip / Take / Track gain.

## Single authority

The model layer stores only linear values: 0 is the only representation of silence, and dB
appears only in text and at input boundaries. The upper bound 16 corresponds to the REAPER
item gain limit of +24.08 dB. The product ceiling after two layers multiply is covered
separately by `GAIN_PRODUCT_MAX`; the product is not clamped back to the single-layer limit.

## Why take needs its own clamp entry

REAPER expresses polarity inversion with a negative take volume: -0.5 is not silence but
half amplitude with inverted phase. Processing a take with the non-negative `clamp_gain`
would mute the inverted take, and both waveform and sound would disappear.

## Frontend mirror

`frontend/src/utils/gainDb.ts` must match this file's constants and bounds one for one. A
numeric difference shows up directly as "the value shown in the UI is not the value
actually rendered".
