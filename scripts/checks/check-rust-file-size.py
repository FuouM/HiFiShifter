#!/usr/bin/env python3
"""Gate: Rust files may not grow past a line budget; today's giants are pinned.

Each backend .rs file is measured twice:
  production lines - the file minus its top-level #[cfg(test)] module blocks;
  test lines       - those blocks, or the whole file for a test file (a file under
                     a tests/ or test_support/ directory, named tests.rs, or ending in
                     _tests.rs/_test.rs).
A file may hold at most PROD_LIMIT production lines and TEST_LIMIT test lines,
unless scripts/checks/rust-file-size-limits.txt pins it at a higher count. A
pinned file may shrink but not grow, and a pinned path must still exist.

Inline test blocks are found by layout: an attribute line "#[cfg(test)]" at
column 0, then "mod <name> {" at column 0, ending at the next "}" at column 0.
An out-of-line declaration ("#[cfg(test)]", attributes, "mod <name>;") counts
as test lines too; its file is a test file.
The repository's rustfmt gate keeps top-level items in that shape.

  python scripts/checks/check-rust-file-size.py            # the gate
  python scripts/checks/check-rust-file-size.py --tighten  # lower pins to current counts
Exit code 0 when every file is within its budget.
"""
from __future__ import annotations

import pathlib
import re
import sys

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

ROOT = pathlib.Path(__file__).resolve().parents[2]
BACKEND = ROOT / "backend"
LIMITS_FILE = pathlib.Path(__file__).resolve().parent / "rust-file-size-limits.txt"
PROD_LIMIT = 1200
TEST_LIMIT = 2000
SKIP_PARTS = {"target", "third-party"}
MOD_OPEN = re.compile(r"^(pub(\([^)]*\))? )?mod [A-Za-z0-9_]+ \{$")
MOD_DECL = re.compile(r"^(pub(\([^)]*\))? )?mod [A-Za-z0-9_]+;$")


def is_test_file(relative: pathlib.PurePosixPath) -> bool:
    name = relative.name
    return (
        "tests" in relative.parts[:-1]
        or "test_support" in relative.parts[:-1]
        or name == "tests.rs"
        or name.endswith("_tests.rs")
        or name.endswith("_test.rs")
    )


def measure(path: pathlib.Path, relative: pathlib.PurePosixPath) -> tuple[int, int]:
    lines = path.read_text(encoding="utf-8").splitlines()
    if is_test_file(relative):
        return 0, len(lines)
    test = 0
    index = 0
    while index < len(lines):
        if lines[index] == "#[cfg(test)]":
            start = index
            cursor = index + 1
            while cursor < len(lines) and lines[cursor].startswith("#["):
                cursor += 1
            if cursor < len(lines) and MOD_OPEN.match(lines[cursor]):
                end = cursor + 1
                while end < len(lines) and lines[end] != "}":
                    end += 1
                test += end - start + 1
                index = end + 1
                continue
            if cursor < len(lines) and MOD_DECL.match(lines[cursor]):
                test += cursor - start + 1
                index = cursor + 1
                continue
        index += 1
    return len(lines) - test, test


def collect() -> dict[tuple[str, str], int]:
    counts: dict[tuple[str, str], int] = {}
    for path in sorted(BACKEND.rglob("*.rs")):
        relative = pathlib.PurePosixPath(path.relative_to(ROOT).as_posix())
        if SKIP_PARTS.intersection(relative.parts):
            continue
        prod, test = measure(path, relative)
        counts[("prod", str(relative))] = prod
        counts[("test", str(relative))] = test
    return counts


def read_pins() -> dict[tuple[str, str], int]:
    pins: dict[tuple[str, str], int] = {}
    for number, line in enumerate(LIMITS_FILE.read_text(encoding="utf-8").splitlines(), start=1):
        text = line.strip()
        if not text or text.startswith("#"):
            continue
        parts = text.split()
        if len(parts) != 3 or parts[0] not in ("prod", "test") or not parts[1].isdigit():
            raise SystemExit(f"check-rust-file-size: bad line {number} in {LIMITS_FILE.name}: {line}")
        pins[(parts[0], parts[2])] = int(parts[1])
    return pins


def write_pins(pins: dict[tuple[str, str], int]) -> None:
    header = [
        "# Pinned line counts for backend Rust files over the default budget",
        "# (production 1200, test 2000). Format: <prod|test> <lines> <path>.",
        "# Lower a pin when its file shrinks; never raise one.",
        "# Written by: python scripts/checks/check-rust-file-size.py --tighten",
    ]
    body = [f"{kind} {count} {path}" for (kind, path), count in sorted(pins.items(), key=lambda item: (item[0][1], item[0][0]))]
    LIMITS_FILE.write_text("\n".join(header + body) + "\n", encoding="utf-8")


def default_limit(kind: str) -> int:
    return PROD_LIMIT if kind == "prod" else TEST_LIMIT


def main() -> int:
    counts = collect()
    pins = read_pins()
    if "--tighten" in sys.argv[1:]:
        tightened = {
            key: min(pin, counts[key])
            for key, pin in pins.items()
            if key in counts and counts[key] > default_limit(key[0])
        }
        write_pins(tightened)
        print(f"check-rust-file-size: {len(pins) - len(tightened)} pin(s) dropped, {len(tightened)} kept")
        return 0
    problems: list[str] = []
    for key, pin in sorted(pins.items()):
        if key not in counts:
            problems.append(f"{key[1]}: pinned ({key[0]}) but the file no longer exists")
    for key, count in sorted(counts.items()):
        kind, path = key
        limit = pins.get(key, default_limit(kind))
        if count > limit:
            source = "its pin" if key in pins else f"the {kind} budget"
            problems.append(f"{path}: {count} {kind} lines > {limit} ({source})")
    if problems:
        print(f"check-rust-file-size: {len(problems)} problem(s):")
        for problem in problems:
            print("  - " + problem)
        return 1
    over = sum(1 for key, count in counts.items() if count > default_limit(key[0]))
    print(f"check-rust-file-size: {len(counts) // 2} file(s) within budget ({over} pinned over the default)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
