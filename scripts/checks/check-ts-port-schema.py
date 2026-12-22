#!/usr/bin/env python3
"""TS port schema gate: the generated kernel schema must match the Rust sources.

The TypeScript backend (docs/plans/2026-12-20-ts-port.md) reads and writes project files
through `frontend/src/tsBackend/serde/kernelSchema.gen.ts`, generated from the kernel's serde
types. A Rust change to a field, default, rename or skip rule must regenerate it, or the TS
side silently opens files differently. Fix with:

    python3 scripts/ts-port/gen_kernel_schema.py
"""

import os
import subprocess
import sys

REPO_ROOT = os.path.abspath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".."))

sys.exit(
    subprocess.run(
        [sys.executable, os.path.join(REPO_ROOT, "scripts", "ts-port", "gen_kernel_schema.py"), "--check"],
        cwd=REPO_ROOT,
    ).returncode
)
