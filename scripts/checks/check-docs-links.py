#!/usr/bin/env python3
"""Gate: every docs/...md path named in code or scripts must exist.

Design notes moved out of source files leave a "Design notes: docs/...md"
pointer behind, and older comments cite plans and specs by path. A pointer to a
file that was never committed, or that moved, compiles and runs; it only fails
the reader. This gate checks every such path under the source trees below.
Exit code 0 when every referenced file exists.
"""
from __future__ import annotations

import pathlib
import re
import sys

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

ROOT = pathlib.Path(__file__).resolve().parents[2]
SCAN = ("backend", "frontend/src", "frontend/tests", "frontend/scripts", "scripts")
SKIP_PARTS = {"target", "node_modules", "third-party", "dist"}
SUFFIXES = {".rs", ".ts", ".tsx", ".js", ".mjs", ".css", ".py", ".ps1", ".sh", ".toml"}
# The first character after "docs/" must be a name character, so placeholders such as
# "docs/...md" in prose are not paths.
PATTERN = re.compile(r"docs/[A-Za-z0-9_-][A-Za-z0-9_./-]*\.md")


def main() -> int:
    missing: list[str] = []
    checked = 0
    for top in SCAN:
        base = ROOT / top
        if not base.is_dir():
            raise SystemExit(f"check-docs-links: missing {top}")
        for path in sorted(base.rglob("*")):
            if path.suffix not in SUFFIXES or not path.is_file():
                continue
            if SKIP_PARTS.intersection(path.relative_to(ROOT).parts):
                continue
            try:
                text = path.read_text(encoding="utf-8")
            except UnicodeDecodeError:
                continue
            for number, line in enumerate(text.splitlines(), start=1):
                for match in PATTERN.finditer(line):
                    checked += 1
                    if not (ROOT / match.group(0)).is_file():
                        relative = path.relative_to(ROOT).as_posix()
                        missing.append(f"{relative}:{number}: {match.group(0)}")
    if missing:
        print(f"check-docs-links: {len(missing)} reference(s) to missing docs:")
        for entry in missing:
            print("  - " + entry)
        return 1
    print(f"check-docs-links: {checked} docs reference(s), all present")
    return 0


if __name__ == "__main__":
    sys.exit(main())
