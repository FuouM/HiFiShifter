#!/usr/bin/env python3
"""Fence the `host::reaper` boundary in the plugin crate.

`host/mod.rs` says general layers reach the host only through the `host` facade
and never name `reaper`; `docs/host-extension-boundary.md` makes "branch on
capabilities, not on the host name" a rule. Today both directions leak:

  * general code (`render/`, `editor/`) names `crate::host::reaper::...`;
  * REAPER code (`host/reaper/`) reaches up into `crate::editor` and
    `crate::render`.

Until the boundary is repaired (refactor plan item P5), this gate freezes it: a
file that is not listed below may not add a crossing. A listed file that no
longer crosses fails too, so the lists only shrink.

Exit code 0 when every crossing is in a listed file, 1 otherwise.
"""

from __future__ import annotations

import pathlib
import re
import sys

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

ROOT = pathlib.Path(__file__).resolve().parents[2]
PLUGIN = ROOT / "backend" / "hifishifter-plugin" / "src"

# General files that name host::reaper (paths relative to PLUGIN).
DOWNWARD_ALLOWED = frozenset({
    "editor/commands.rs",
    "editor/routing.rs",  # inline tests only (MockHost)
    "editor/session/host.rs",
    "editor/session/render.rs",
    "render/document.rs",
    "render/extension/ara.rs",
    "render/extension/binding.rs",
    "render/extension/mod.rs",
    "render/extension/roles.rs",
    "render/extension/session.rs",
})

# REAPER files that reach up into the editor or render layers.
UPWARD_ALLOWED = frozenset({
    "host/reaper/clipboard.rs",
    "host/reaper/host_edit.rs",
    "host/reaper/host_split.rs",
    "host/reaper/host_timer.rs",
    "host/reaper/ui_inventory.rs",
    "host/reaper/undo.rs",
})

DOWNWARD = re.compile(r"\bhost::reaper\b")
UPWARD = re.compile(r"\bcrate::(?:editor|render)::")


def is_test_file(path: pathlib.Path) -> bool:
    return "test" in path.name or "tests" in path.parts


def crossing_files(roots: list[str], pattern: re.Pattern[str]) -> set[str]:
    found: set[str] = set()
    for root in roots:
        for path in (PLUGIN / root).rglob("*.rs"):
            if is_test_file(path):
                continue
            if pattern.search(path.read_text(encoding="utf-8")):
                found.add(path.relative_to(PLUGIN).as_posix())
    return found


def report(label: str, found: set[str], allowed: frozenset[str]) -> bool:
    new = sorted(found - allowed)
    stale = sorted(allowed - found)
    if new:
        print(f"\n{label}: new crossing in files that are not allowlisted:")
        for path in new:
            print(f"  - {path}")
    if stale:
        print(f"\n{label}: allowlisted files that no longer cross (remove them):")
        for path in stale:
            print(f"  - {path}")
    return not new and not stale


def main() -> int:
    downward = crossing_files(["render", "editor"], DOWNWARD)
    upward = crossing_files(["host/reaper"], UPWARD)
    print(
        f"check-host-boundary: {len(downward)} general file(s) name host::reaper, "
        f"{len(upward)} REAPER file(s) reach into editor/render"
    )
    ok = report("render/editor -> host::reaper", downward, DOWNWARD_ALLOWED)
    ok = report("host/reaper -> editor/render", upward, UPWARD_ALLOWED) and ok
    if not ok:
        print(
            "\nRoute the dependency through the host facade (capabilities, neutral "
            "types) instead; see docs/host-extension-boundary.md."
        )
        return 1
    print("host::reaper boundary unchanged")
    return 0


if __name__ == "__main__":
    sys.exit(main())
