# dockTree.ts

Source: `frontend/src/features/dock/dockTree.ts`

Pure operations on the dock layout tree.

All are pure functions: tree + parameters → new tree. No Redux, no DOM, no React. This way the most error-prone geometry logic — "dock / split / merge / reorder" — can be unit-tested directly without jsdom (this repo's vitest is not configured with jsdom, so pure-logic tests are the only feasible automated test surface).

## Invariants (guaranteed by `normalizeTree`, run after every modification)

1. No empty tab group — a group whose last tab was removed is pruned;
2. No single-child split — after one side is pruned, the parent split collapses into the surviving side;
3. `active` is always a member of `tabs`;
4. `ratio` is clamped to [0.05, 0.95] (an extreme ratio would degrade one side into an unusable narrow strip).
