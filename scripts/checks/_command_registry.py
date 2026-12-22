"""Read the frontend command registry (`frontend/src/services/ipc/registry.ts`).

The registry is a TypeScript object literal; gates read it as text. Its source
format is fixed by the comment at the top of registry.ts:

  * one entry per command, starting a line at four spaces: `    name: builder,`;
  * a builder shared by several commands is a top-level
    `const xxxArgs: ArgBuilder = ...;` block above the table, ended by a blank line.

`registry_entries()` returns {command: builder source}, with shared builder names
resolved to their source, so callers can scan the literal keys each command sends.
"""

from __future__ import annotations

import pathlib
import re

ROOT = pathlib.Path(__file__).resolve().parents[2]
REGISTRY = ROOT / "frontend" / "src" / "services" / "ipc" / "registry.ts"

_ENTRY = re.compile(r"^    ([a-z][a-z0-9_]*): ?(.*)$")
_SHARED = re.compile(r"^const ([A-Za-z0-9_]+): ArgBuilder = (.*)$")
_LINE_COMMENT = re.compile(r"//[^\n]*")


def _strip_line_comments(text: str) -> str:
    return _LINE_COMMENT.sub("", text)


def registry_entries(text: str | None = None) -> dict[str, str]:
    if text is None:
        text = REGISTRY.read_text(encoding="utf-8")
    lines = text.splitlines()

    shared: dict[str, str] = {}
    index = 0
    while index < len(lines):
        match = _SHARED.match(lines[index])
        if not match:
            index += 1
            continue
        body = [match.group(2)]
        index += 1
        while index < len(lines) and lines[index].strip():
            body.append(lines[index])
            index += 1
        shared[match.group(1)] = _strip_line_comments("\n".join(body))

    start = next(
        (i for i, line in enumerate(lines) if line.startswith("const COMMANDS = {")), None
    )
    if start is None:
        return {}
    end = next(
        (i for i in range(start, len(lines)) if lines[i].startswith("} satisfies")), len(lines)
    )
    entries: dict[str, str] = {}
    current: str | None = None
    body: list[str] = []
    for line in lines[start + 1 : end]:
        match = _ENTRY.match(line)
        if match:
            if current is not None:
                entries[current] = _strip_line_comments("\n".join(body))
            current = match.group(1)
            body = [match.group(2)]
        elif current is not None:
            body.append(line)
    if current is not None:
        entries[current] = _strip_line_comments("\n".join(body))
    for name, source in entries.items():
        reference = source.strip().rstrip(",").strip()
        if reference in shared:
            entries[name] = shared[reference]
    return entries
