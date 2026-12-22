#!/usr/bin/env python3
"""Pin the resolved Cargo features of every shipped artifact.

[Why] Cargo unions features across the build graph, and that union has broken products
before: CLAP once built its kernel without `onnx` (no pitch line after capture), and a
graph that pulls src-tauri's `vslib` into a plug-in shell makes the host fail to load it.
Neither shows up as a compile error. This gate resolves each artifact alone, the way it is
built (`-p <artifact>`, normal and build edges, every target platform), and compares the
enabled feature set of every package with the snapshot in scripts/checks/feature-tree/.
A manifest edit that changes what an artifact compiles is then a reviewed snapshot diff.

Run with the repo toolchain loaded (`. ./env.ps1` sets CARGO_HOME):
    python scripts/checks/check-feature-tree.py           # compare (exit 1 on drift)
    python scripts/checks/check-feature-tree.py --bless   # rewrite the snapshots
"""

from __future__ import annotations

import argparse
import difflib
import os
import re
import subprocess
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
MANIFEST = REPO_ROOT / "backend" / "Cargo.toml"
SNAPSHOT_DIR = Path(__file__).resolve().parent / "feature-tree"

# The three artifacts the release builds, each resolved alone (see run-rust-gates.ps1:
# the shells are never built in one invocation with src-tauri).
ARTIFACTS = ("HiFiShifter", "hifishifter-vst3", "hifishifter-clap")

# Path crates print their checkout directory; the snapshot must not depend on it.
LOCAL_SOURCE = re.compile(r" \((?:[A-Za-z]:[\\/]|/)[^)]*\)")


def cargo_executable() -> Path:
    home = os.environ.get("CARGO_HOME")
    if not home:
        raise SystemExit("CARGO_HOME is not set: dot-source env.ps1 before running this gate")
    name = "cargo.exe" if os.name == "nt" else "cargo"
    cargo = Path(home) / "bin" / name
    if not cargo.is_file():
        raise SystemExit(f"no cargo at {cargo}")
    return cargo


def resolved_features(cargo: Path, package: str) -> str:
    command = [
        str(cargo), "tree", "--manifest-path", str(MANIFEST), "--locked",
        "-p", package, "-e", "normal,build", "--target", "all",
        "--prefix", "none", "-f", "{p}|{f}",
    ]
    result = subprocess.run(command, capture_output=True, text=True, encoding="utf-8")
    if result.returncode != 0:
        sys.stderr.write(result.stderr)
        raise SystemExit(f"cargo tree failed for {package} (exit {result.returncode})")
    lines = set()
    for line in result.stdout.splitlines():
        if "|" not in line:
            continue
        line = line.removesuffix(" (*)")
        name, features = line.split("|", 1)
        name = LOCAL_SOURCE.sub("", name)
        lines.add(f"{name} [{features}]")
    return "".join(f"{line}\n" for line in sorted(lines))


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--bless", action="store_true", help="rewrite the snapshots")
    args = parser.parse_args()

    cargo = cargo_executable()
    drifted = []
    for package in ARTIFACTS:
        actual = resolved_features(cargo, package)
        snapshot = SNAPSHOT_DIR / f"{package}.txt"
        if args.bless:
            SNAPSHOT_DIR.mkdir(exist_ok=True)
            snapshot.write_text(actual, encoding="utf-8", newline="\n")
            print(f"wrote {snapshot.relative_to(REPO_ROOT).as_posix()}")
            continue
        expected = snapshot.read_text(encoding="utf-8") if snapshot.is_file() else ""
        if actual != expected:
            drifted.append(package)
            sys.stdout.writelines(difflib.unified_diff(
                expected.splitlines(keepends=True), actual.splitlines(keepends=True),
                f"snapshot/{package}.txt", f"resolved/{package}"))
    if drifted:
        print(f"feature tree drifted for: {', '.join(drifted)}")
        print("review the diff; if intended, rerun with --bless and commit the snapshots")
        return 1
    if not args.bless:
        print(f"feature tree: {len(ARTIFACTS)} artifact(s) match their snapshots")
    return 0


if __name__ == "__main__":
    sys.exit(main())
