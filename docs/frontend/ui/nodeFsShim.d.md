# nodeFsShim.d.ts

Source: `frontend/src/ui/nodeFsShim.d.ts`

Test-only: a minimal file-system declaration.

## Why it is needed

The typography-hierarchy gate and the interaction-coverage gate must read **source text** (they cannot restate the rules, otherwise the test and the thing under test share an origin and the assertion is meaningless). But `?raw` does not work for this project's `.css` — vitest replaces every `.css` with an empty module (verified: both `?raw` and `import.meta.glob(..., { query: "?raw" })` return an empty string); the `?raw` approach of `historyOpLabels.test.ts` only holds for non-CSS / non-asset files.

## Why not `/// <reference types="node" />`

That would merge the whole set of node types into the entire program, possibly making things like `setTimeout` in browser code be inferred as Node's return type. Only the few functions the tests really use are declared here, for the smallest surface.
