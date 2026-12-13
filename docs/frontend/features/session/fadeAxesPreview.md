# fadeAxesPreview.ts

Source: `frontend/src/features/session/fadeAxesPreview.ts`

Local display projection of host fade axes.

hostFades is not a persisted field but read-only display metadata sent down by the backend along with TimelineState; an authoritative snapshot replaces it as a whole. The canvas, waveform and hit testing of continuous-axis hosts (REAPER >= 7.81) read only hostFades, so if only fadeInDir/fadeInS were changed during a curvature drag, the picture would stay at the old value until the receipt after release makes it jump. Here the pending axes are mirrored into hostFades so that "local preview" and "authoritative receipt" use isomorphic fields.

The same priority as backend host_edit.rs is kept:

- continuous + a legal shape: curvature takes the preset value, and the dir in the patch is ignored;
- if the same patch explicitly gives S: the explicit S wins, otherwise the preset S is used;
- without a shape, dir/S each take effect;
- shape not an integer 0..6: the backend writes no axis, and locally nothing is guessed either.
