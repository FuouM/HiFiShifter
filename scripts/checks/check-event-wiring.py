#!/usr/bin/env python3
"""Verify every backend event the frontend listens to is still emitted.

Event names are bare strings on both sides: `app.emit("track_meter", ...)` in
Rust, `listen("track_meter", ...)` / `useHostEvent("track_meter", ...)` in the
frontend. A rename on either side compiles and silently stops delivery.

The check: every event name the frontend listens to must appear as a string
literal in non-test backend Rust (where it is emitted, directly or through a
constant whose definition holds the literal). Window-to-window events emitted by
the frontend itself go through named constants, not literals, so they are not
collected as listened names.

The event-name table (`hifishifter_kernel::event_names`, mirrored by the frontend's
`services/ipc/events.ts`) is checked too: every listened event must be in it, and
every name in it must still be emitted. The table file itself does not count as an
emitter.

Exit code 0 when every listened event is accounted for, 1 otherwise.
"""

from __future__ import annotations

import pathlib
import re
import sys

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

ROOT = pathlib.Path(__file__).resolve().parents[2]
FRONTEND = ROOT / "frontend" / "src"
BACKEND = ROOT / "backend"
EVENT_TABLE = BACKEND / "hifishifter-kernel" / "src" / "event_names.rs"
TABLE_ENTRY = re.compile(r'^pub const [A-Z0-9_]+: &str = "([A-Za-z0-9_:\-]+)";', re.MULTILINE)

# Listened by the frontend, emitted by nothing. Each entry is a known dead
# listener; remove it when the listener is removed or the event is emitted again
# (stale entries fail the gate).
KNOWN_DEAD_LISTENERS = frozenset({
    # AppearanceSettingsPanel listens for it; the detached-window bridge now
    # sends BRIDGE_APPEARANCE_EVENT instead.
    "appearance-applied",
})

LISTEN = re.compile(
    r"\b(?:listen|once|useHostEvent)(?:<[^>()]*>)?\(\s*\"([A-Za-z0-9_:\-]+)\"",
    re.MULTILINE,
)
LITERAL = re.compile(r"\"([A-Za-z0-9_:\-]+)\"")


def is_test_path(path: pathlib.Path) -> bool:
    name = path.name
    return (
        "test" in name
        or "tests" in path.parts
        or "__tests__" in path.parts
        or "__fixtures__" in path.parts
    )


def listened_events() -> dict[str, pathlib.Path]:
    events: dict[str, pathlib.Path] = {}
    for path in sorted(FRONTEND.rglob("*")):
        if path.suffix not in {".ts", ".tsx"} or is_test_path(path):
            continue
        for name in LISTEN.findall(path.read_text(encoding="utf-8")):
            events.setdefault(name, path)
    return events


def backend_literals() -> set[str]:
    literals: set[str] = set()
    for path in BACKEND.rglob("*.rs"):
        parts = path.relative_to(BACKEND).parts
        if parts[0] in {"target", "third-party"} or is_test_path(path) or path == EVENT_TABLE:
            continue
        literals |= set(LITERAL.findall(path.read_text(encoding="utf-8")))
    return literals


def main() -> int:
    listened = listened_events()
    literals = backend_literals()
    if len(listened) < 10:
        print(f"check-event-wiring: only {len(listened)} listened events found; the scan is broken")
        return 1
    dead = sorted(name for name in listened if name not in literals)
    unexplained = [name for name in dead if name not in KNOWN_DEAD_LISTENERS]
    stale = sorted(KNOWN_DEAD_LISTENERS - set(dead))
    print(f"check-event-wiring: {len(listened)} listened event(s), {len(dead)} known dead")
    if unexplained:
        print("\nthe frontend listens for events no backend emits:")
        for name in unexplained:
            print(f"  - {name} ({listened[name].relative_to(ROOT).as_posix()})")
        print("\nEmit the event again, or update the listener to the new name.")
        return 1
    if stale:
        print("\nKNOWN_DEAD_LISTENERS entries that are no longer dead:")
        for name in stale:
            print(f"  - {name}")
        return 1
    table = set(TABLE_ENTRY.findall(EVENT_TABLE.read_text(encoding="utf-8")))
    if len(table) < 10:
        print(f"check-event-wiring: only {len(table)} names in event_names.rs; the scan is broken")
        return 1
    not_in_table = sorted(set(listened) - table - KNOWN_DEAD_LISTENERS)
    not_emitted = sorted(table - literals)
    if not_in_table:
        print("\nlistened events missing from the event-name table (event_names.rs + events.ts):")
        for name in not_in_table:
            print(f"  - {name} ({listened[name].relative_to(ROOT).as_posix()})")
        return 1
    if not_emitted:
        print("\nevent-name table entries no backend emits any more:")
        for name in not_emitted:
            print(f"  - {name}")
        return 1
    print(f"every listened event is emitted by the backend; table: {len(table)} name(s)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
