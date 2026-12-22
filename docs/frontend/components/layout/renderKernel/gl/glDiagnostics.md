# glDiagnostics.ts

Source: `frontend/src/components/layout/renderKernel/gl/glDiagnostics.ts`

Render kernel · WebGL availability diagnostics

## Main content

In an environment that has **already failed**, collects displayable troubleshooting information: whether WebGL2 / WebGL1 is available, userAgent, devicePixelRatio.

## Purpose

The timeline kernel is the only rendering path; when WebGL2 is unavailable there is no fallback, and the failure screen the user sees is the only exit — it must give information that allows self-service troubleshooting.

## Why the GPU model cannot be obtained (important)

renderer / vendor require creating a `webgl2` context and reading `WEBGL_debug_renderer_info`, and in the environment this function runs in, that probe **also returns null**. So this module **does not provide** that field, rather than giving an undefined that would make people think it was obtained.

## Relationship with other modules

- Upstream: `KernelUnavailableNotice` calls it at render time.
- Downstream: pure probing; it does no writes or rendering.
- Independence: depends only on `document` (which may be absent), not on React; when `document` is missing or `getContext` throws, it is treated as "unavailable" and never throws upward — it runs on a machine that is already having problems.
