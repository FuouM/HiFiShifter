# kernelAvailability.ts

Source: `frontend/src/components/layout/timeline/kernel/kernelAvailability.ts`

Timeline kernel · availability decision.

## Main content

Reduces "has the kernel failed this session" to a testable pure function, so the panel can decide whether to render the render kernel or the failure UI.

## Purpose: why it deserves its own module

The kernel is the **only** render path, and on failure there is **no fallback**: only the failure UI can be shown. The constraint "failure must report an error rather than silently show blank" is user-perceivable behavior and must be guarded by a test. But the panel is a `.tsx`, and this project's Vitest runs in a node environment (no jsdom), so the component cannot be referenced by unit tests. Hence the decision is extracted into a pure function.

## Historical background (do not delete)

The kernel used to be an opt-in path whose default once followed `import.meta.env.DEV`, which caused packaged builds to **silently fall back to the old renderer** (Phase 3 plan R8): all the stutter reports on real Windows machines came from the old implementation. The old implementation has been removed, but the conclusion "never silently degrade" is kept here: a failure must be explicitly reported to the user.

## Relation to other modules

- Upstream: `TimelinePanel` passes in the failure state reported back by `TimelineKernelView`.
- Downstream: the panel renders `TimelineKernelView` or `KernelUnavailableNotice` accordingly.
- Independence: pure function, no DOM / React dependency.
