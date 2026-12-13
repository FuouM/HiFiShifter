# sceneBuilders.ts

Source: `frontend/src/components/layout/pianoRoll/panel/sceneBuilders.ts`

The parameter editor's "what to draw": grid spec, curve layers, selection and block rects, vertical-axis value conversion.

## Why a separate file

These functions are **pure computation**: given a set of parameters, work out what to put on the canvas. They write no React state, touch no DOM (except reading canvas size), and send no requests. They were previously mixed with state, side effects and command dispatch in the same hook — a question like "how does the vertical axis map a value to pixels" had to be found among several thousand lines.

## How dependencies are obtained

The captured values each function needs are packed by the caller and passed in (`Pick<ModelDeps, …>`, the field list derived by AST scan; same-named local variables the function body declares itself do not count as dependencies). Function bodies are moved over as is, destructuring back into local variables at the start.

## Why some functions still take parameters

Functions like `buildCurveLayers(axis)` are called by "the current paint", and the parameters are that paint's data; captured values are the part stable across renders. They are passed separately, to avoid rebuilding a large object on every paint.

## Boundary

Compute only, never draw: the thing that hands results to the canvas is `drawFrame.ts`.
