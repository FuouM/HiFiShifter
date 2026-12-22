# utils.ts

Source: `frontend/src/components/layout/pianoRoll/utils.ts`

Parameter editor (Piano Roll) dependency-free utility functions

## Contents

1. Coordinate conversion between frame ↔ time ↔ pixel;
2. Basic music judgments (`isBlackKey`).

## Purpose

This module is a **dependency-free leaf module**: it imports no components and triggers neither Redux nor the DOM. So both the rendering layer (Canvas2D and GL paths) and node-environment unit tests can safely reference it.

## Why this matters

`render.ts` indirectly pulls in browser-only modules such as the Redux store via the `../timeline` barrel file; any test that imports `render.ts` in a node environment (this project's Vitest has no jsdom) crashes on a bare `localStorage`. Shared pure logic must live here, rather than being "exported along the way" from the rendering module.

## Relationship to other modules

Referenced by both `render.ts` (Canvas2D path) and `kernel/host/pianoRollKernelHost.ts` (GL path), ensuring the two paths use the same convention.
