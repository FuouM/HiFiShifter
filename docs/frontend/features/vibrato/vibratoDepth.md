# vibratoDepth.ts

Source: `frontend/src/features/vibrato/vibratoDepth.ts`

The canonical unit of depth and per-parameter conversion.

## Why this layer is needed

A preset stores internally only one number (`depthCents`), but the same `30` is a completely different quantity on different parameters: on pitch it is ±0.3 semitone, on dynamics ±30% multiplier, on tension (±100) ±30 units, on breathiness (±10000) ±3000. Without conversion a preset would be usable on a single parameter only.

## Conversion table

The two quantities `factor` and `mode` cover all cases:

```
additive       : value = base + depthCents * factor * wave
multiplicative : value = base * (1 + depthCents * factor * wave)
```

| Parameter family        | Example                                                     | mode           | factor         | Basis                        |
| ----------------------- | ----------------------------------------------------------- | -------------- | -------------- | ---------------------------- |
| Pitch (semitone value)  | `pitch`                                                     | additive       | 0.01           | 1 semitone = 100 cents       |
| cents-type parameters   | `child_pitch_offset_cents@*`                                | additive       | 1              | the value itself is cents    |
| scale-degree parameters | `child_pitch_offset_degrees@*`                              | additive       | 0.01           | 1 degree nominal = 100 cents |
| multiplicative gains    | `dyn` / `volume` / `breath_gain`                            | multiplicative | 0.01           | cents/100 is the depth ratio |
| other raw ranges        | `hifigan_tension` / `hifigan_growl` / `breathiness` / `pan` | additive       | half range/100 | percentage of range          |

## Silence protection for the multiplicative family

`dyn` / `volume` / `breath_gain` are all gains: under multiplicative modulation `base = 0` stays `0`, and silent frames are not "lifted". The historical implementation wrongly used additive on `volume` / `breath_gain`, giving a breathing feel in silent segments.

## Two more things to decide per parameter beyond conversion

The same `depthCents` on different parameters is a completely different quantity, so besides "cents → native unit" this file also handles:

- {@link fullSwingCentsFor}: how many cents the "full swing" of this parameter is — depth is clamped within it, otherwise the write entry flattens the part beyond the range and the waveform top gets a flat top;
- {@link depthStepCentsFor}: how many cents one adjustment step moves — always 1/{@link FULL_SWING_DIVISIONS} of the full swing, so "from zero to full" takes the same number of steps on every parameter, rather than 100 steps for pitch and 400 for pan.
