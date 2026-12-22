#!/usr/bin/env python3
"""Gate: the kernel reads `HIFISHIFTER_*` environment variables only in env_config.rs.

Every variable the kernel honours is a typed accessor in
`backend/hifishifter-kernel/src/env_config.rs` (and documented in
docs/backend/hifishifter-kernel/env_config.md). A string literal that starts with
`HIFISHIFTER_` anywhere else in kernel production code is a second, undocumented read
site: two parsers of one variable drift (one trims, one does not; one treats an empty
value as unset, one does not), and nobody can list what the process honours.

Allowed outside env_config.rs: `build_info.rs` (compile-time `option_env!` reads of git
metadata, not process environment), test files and `#[cfg(test)] mod` bodies (tests set
the variables by their literal names), and comments.
Exit code 0 when no stray literal exists.
"""
import os
import re
import sys

if hasattr(sys.stdout, 'reconfigure'):
    sys.stdout.reconfigure(encoding='utf-8', errors='replace')

CHECKS_DIR = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, CHECKS_DIR)
from _rust_source import blank_test_modules, is_test_source, line_of, read_source  # noqa: E402

REPO_ROOT = os.path.abspath(os.path.join(CHECKS_DIR, '..', '..'))
KERNEL_SRC = os.path.join(REPO_ROOT, 'backend', 'hifishifter-kernel', 'src')
ALLOWED = {'env_config.rs', 'build_info.rs'}
LITERAL = re.compile(r'"HIFISHIFTER_')


def blank_comments(src):
    """Blank `//` and `/* */` comments, keeping strings, newlines and offsets."""
    out = []
    i = 0
    n = len(src)
    while i < n:
        c = src[i]
        if c == '/' and i + 1 < n and src[i + 1] == '/':
            j = src.find(chr(10), i)
            j = n if j == -1 else j
            out.append(' ' * (j - i))
            i = j
            continue
        if c == '/' and i + 1 < n and src[i + 1] == '*':
            j = src.find('*/', i + 2)
            j = n if j == -1 else j + 2
            out.append(''.join(ch if ch == chr(10) else ' ' for ch in src[i:j]))
            i = j
            continue
        if c == '"':
            j = i + 1
            while j < n:
                if src[j] == '\\':
                    j += 2
                    continue
                if src[j] == '"':
                    j += 1
                    break
                j += 1
            out.append(src[i:j])
            i = j
            continue
        out.append(c)
        i += 1
    return ''.join(out)


def main():
    offenders = []
    scanned = 0
    for root, dirs, files in os.walk(KERNEL_SRC):
        dirs.sort()
        for name in sorted(files):
            if not name.endswith('.rs'):
                continue
            path = os.path.join(root, name)
            relative = os.path.relpath(path, REPO_ROOT).replace(os.sep, '/')
            if is_test_source(relative) or name in ALLOWED:
                continue
            scanned += 1
            src = blank_test_modules(blank_comments(read_source(path)))
            for match in LITERAL.finditer(src):
                offenders.append('%s:%d' % (relative, line_of(src, match.start())))
    if scanned == 0:
        print('check-kernel-env-reads: no kernel sources found under %s' % KERNEL_SRC)
        return 1
    if offenders:
        print('check-kernel-env-reads: HIFISHIFTER_* literal outside env_config.rs:')
        for entry in offenders:
            print('  ' + entry)
        print('Add a typed accessor to env_config.rs and call it instead.')
        return 1
    print('check-kernel-env-reads: ok (%d files scanned)' % scanned)
    return 0


if __name__ == '__main__':
    sys.exit(main())
