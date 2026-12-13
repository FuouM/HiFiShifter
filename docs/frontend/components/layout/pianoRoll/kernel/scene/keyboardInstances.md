# keyboardInstances.ts

Source: `frontend/src/components/layout/pianoRoll/kernel/scene/keyboardInstances.ts`

Parameter editor kernel · piano keyboard axis instance building (pure functions)

## Contents

Computes the left keyboard axis (white keys / black keys / black-key right-edge gradient / key separator lines) as rect instances in **viewport coordinates**, for WebGL2 instanced rendering upload.

## Purpose

The keyboard axis is one of the largest static layers (up to 60 keys × several primitives), and it **depends only on pitchView** — neither playback nor horizontal scrolling changes it. After phase 2 moves it to GL, playback frames no longer need to redraw these hundreds of primitives.

## Correspondence with render.ts

- white / black key base colors → `render.ts:445-461`
- black-key right-edge gradient → `render.ts:455-460`
- key separator lines → `render.ts:488-495`

## Coordinate convention

Everything is in **viewport coordinates**: the keyboard axis does not take part in horizontal scrolling, and `valueToY` directly gives viewport y, so the GL side's `u_viewOrigin` must be passed (0, 0) (same convention as the grid layer).

## Relationship to other modules

- Upstream: called by `pianoRollKernelHost` when geometry changes.
- Downstream: instance buffer (`writeFlatInstance`) → WebGL2.
- Independence: pure functions, no dependency on DOM / WebGL / React.
