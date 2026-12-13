# tempoMap.ts

Source: `frontend/src/utils/tempoMap.ts`

Tempo Map utility module.

HiFiShifter's timeline uses "seconds" as its absolute coordinate (clip position, playhead and parameter frames are all seconds/frames), so the Tempo Map adopts a "time-anchored" model:

- each change point (TempoPoint) is anchored at an absolute second position;
- a point carries BPM, time signature (numerator / denominator) and optional key-signature data;
- it takes effect from that second position until the next change point;
- musical time (beats / bar.beat) is derived entirely from the Tempo Map, and editing change points does not move any audio.

The time signature is the concept of "beats per bar": beats in a bar = numerator * 4 / denominator. A key signature of null at a change point means "follow the previous key signature" (transparent: keep using the nearest earlier explicit key signature, and use the project key when there is no explicit key signature at all); a time signature of null at a change point means "follow the previous time signature" (the initial point at position 0 must carry the time signature explicitly).
