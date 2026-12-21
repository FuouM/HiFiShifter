#!/usr/bin/env python3
"""Generates the kana-to-romaji table the TS search port uses in place of the `wana_kana` crate.

Why: the Rust kernel's search (`hifishifter-kernel/src/search/translit.rs`) calls
`wana_kana::ConvertJapanese::to_romaji`, whose conversion is a trie written out by hand in
`wana_kana-<ver>/src/to_romaji_node_tree.rs`. The TS port (frontend/src/tsBackend/kernel/search/)
walks the same trie, so this script reads the trie from the crate source in the cargo registry
and writes it as a flat path -> output table:

    python3 scripts/ts-port/gen_romaji_tree.py          # rewrite the generated file
    python3 scripts/ts-port/gen_romaji_tree.py --check  # exit 1 if it is out of date

Every node of the trie is listed (also nodes whose output is ""), so "is this path a node" is a
lookup. The half-width katakana trie is not needed: translit NFKC-normalises each kana run first,
so half-width katakana never reach `to_romaji`.

The crate version is read from Cargo.lock; the crate source must be in the cargo registry
(any `cargo build` / `cargo test` of the kernel fetches it).
"""

from __future__ import annotations

import argparse
import glob
import json
import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
OUT = os.path.join(ROOT, "frontend/src/tsBackend/kernel/search/romajiTree.gen.ts")
CRATE = "wana_kana"


def crate_version() -> str:
    lock = open(os.path.join(ROOT, "backend/Cargo.lock"), encoding="utf-8").read()
    m = re.search(r'name = "%s"\nversion = "([^"]+)"' % CRATE, lock)
    if not m:
        sys.exit(f"{CRATE} not in backend/Cargo.lock")
    return m.group(1)


def crate_source(version: str) -> str:
    home = os.environ.get("CARGO_HOME", os.path.expanduser("~/.cargo"))
    hits = glob.glob(os.path.join(home, f"registry/src/*/{CRATE}-{version}/src/to_romaji_node_tree.rs"))
    if not hits:
        sys.exit(f"{CRATE}-{version} source not found in the cargo registry; build the kernel first")
    return open(hits[0], encoding="utf-8").read()


TOKEN = re.compile(
    r"""\s*(?:
        (?P<char>'(?:\\u\{[0-9a-fA-F]+\}|\\.|[^'\\])')
      | (?P<str>"(?:\\.|[^"\\])*")
      | (?P<word>[A-Za-z_]+!?)
      | (?P<punct>[(){}\[\],:;=])
    )""",
    re.VERBOSE,
)


def unescape(body: str) -> str:
    out = []
    i = 0
    while i < len(body):
        c = body[i]
        if c != "\\":
            out.append(c)
            i += 1
            continue
        nxt = body[i + 1]
        if nxt == "u":
            end = body.index("}", i)
            out.append(chr(int(body[i + 3 : end], 16)))
            i = end + 1
            continue
        simple = {"n": "\n", "t": "\t", "\\": "\\", "'": "'", '"': '"', "0": "\0"}
        if nxt not in simple:
            sys.exit(f"unknown escape \\{nxt}")
        out.append(simple[nxt])
        i += 2
    return "".join(out)


def tokenize(src: str) -> list[tuple[str, str]]:
    start = src.index("let transitions = Some(vec![") + len("let transitions = ")
    end = src.index("let mut node = Node", start)
    body = re.sub(r"//[^\n]*", "", src[start:end])
    toks: list[tuple[str, str]] = []
    pos = 0
    while pos < len(body):
        if body[pos:].strip() == "":
            break
        m = TOKEN.match(body, pos)
        if not m:
            sys.exit(f"cannot tokenize near: {body[pos:pos + 40]!r}")
        kind = m.lastgroup
        text = m.group(kind)
        if kind == "char":
            toks.append(("char", unescape(text[1:-1])))
        elif kind == "str":
            toks.append(("str", unescape(text[1:-1])))
        else:
            toks.append((kind, text))
        pos = m.end()
    return toks


class Parser:
    def __init__(self, toks: list[tuple[str, str]]):
        self.toks = toks
        self.i = 0

    def take(self, kind: str, text: str | None = None) -> str:
        k, t = self.toks[self.i]
        if k != kind or (text is not None and t != text):
            sys.exit(f"expected {kind} {text!r}, got {k} {t!r} at token {self.i}")
        self.i += 1
        return t

    def peek(self) -> tuple[str, str]:
        return self.toks[self.i]

    def transitions(self) -> list[tuple[str, dict]]:
        # Some(vec![ (char, Node {...}), ... ])
        self.take("word", "Some")
        self.take("punct", "(")
        self.take("word", "vec!")
        self.take("punct", "[")
        out = []
        while self.peek() != ("punct", "]"):
            self.take("punct", "(")
            ch = self.take("char")
            self.take("punct", ",")
            node = self.node()
            if self.peek() == ("punct", ","):
                self.take("punct", ",")
            self.take("punct", ")")
            if self.peek() == ("punct", ","):
                self.take("punct", ",")
            out.append((ch, node))
        self.take("punct", "]")
        self.take("punct", ")")
        return out

    def node(self) -> dict:
        self.take("word", "Node")
        self.take("punct", "{")
        self.take("word", "transitions")
        self.take("punct", ":")
        if self.peek() == ("word", "None"):
            self.take("word", "None")
            trans: list = []
        else:
            trans = self.transitions()
        self.take("punct", ",")
        self.take("word", "output")
        self.take("punct", ":")
        output = self.take("str")
        if self.peek() == ("punct", ","):
            self.take("punct", ",")
        self.take("punct", "}")
        return {"transitions": trans, "output": output}


def flatten(trans: list[tuple[str, dict]], prefix: str, out: dict[str, str]) -> None:
    # The crate sorts each transition list (stable, by char) and looks up with
    # `binary_search_by_key`. The trie lists some chars twice (`ゔ` five times); Rust's binary
    # search (1.82+) settles on the last of equal keys, so the last listed node wins. The
    # parity fixture (`ts_port_translit.rs`) pins this with `ゔ` inputs.
    chosen: dict[str, dict] = {}
    for ch, node in trans:
        chosen[ch] = node
    for ch, node in chosen.items():
        out[prefix + ch] = node["output"]
        flatten(node["transitions"], prefix + ch, out)


def render(version: str, table: dict[str, str]) -> str:
    lines = [
        f"// Generated by scripts/ts-port/gen_romaji_tree.py from {CRATE}-{version}"
        " src/to_romaji_node_tree.rs.",
        "// Do not edit. Every trie node, keyed by its path from the root; the value is the",
        '// node\'s output (possibly ""). Regenerate after a wana_kana version bump.',
        "",
        "export const ROMAJI_TREE: ReadonlyMap<string, string> = new Map<string, string>([",
    ]
    for path in sorted(table):
        lines.append(f"  [{json.dumps(path, ensure_ascii=False)}, {json.dumps(table[path], ensure_ascii=False)}],")
    lines.append("]);")
    lines.append("")
    return "\n".join(lines)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--check", action="store_true")
    args = ap.parse_args()
    version = crate_version()
    parser = Parser(tokenize(crate_source(version)))
    trans = parser.transitions()
    if parser.i != len(parser.toks) and parser.toks[parser.i:] != [("punct", ";")]:
        sys.exit(f"trailing tokens: {parser.toks[parser.i:parser.i + 5]}")
    table: dict[str, str] = {}
    flatten(trans, "", table)
    text = render(version, table)
    if args.check:
        current = open(OUT, encoding="utf-8").read() if os.path.exists(OUT) else ""
        if current != text:
            print(f"{os.path.relpath(OUT, ROOT)} is out of date; run {sys.argv[0]}")
            return 1
        return 0
    os.makedirs(os.path.dirname(OUT), exist_ok=True)
    with open(OUT, "w", encoding="utf-8") as f:
        f.write(text)
    print(f"wrote {len(table)} nodes to {os.path.relpath(OUT, ROOT)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
