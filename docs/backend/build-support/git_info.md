# git_info.rs

Source: `backend/build-support/src/git_info.rs`

Shared injection of git build information (commit, dirty flag, GitHub URL, probe marker).

## Call it only from the reading crate

`rustc-env` is injected per crate, and the `option_env!` reads live in
`hifishifter_kernel::build_info`, so only the kernel's `build.rs` calls `emit`. The app and
the plugin read the same build identity through the kernel.

```ignore
fn main() {
    hifishifter_build_support::git_info::emit(&["src"]);
}
```

`watched` lists package-root-relative paths that affect the artifact's content; only changes
to them should flip the dirty flag. Edits to README or docs do not affect the artifact and
must not mark the build dirty, otherwise the answer to "which commit is this binary" becomes
"always dirty", which carries no signal.

## `git_is_runnable`

Whether the `git` executable itself can run, kept separate from "it ran but this is not a
repository".

`git rev-parse HEAD` returns `None` for two causes that need different handling:

- `git` is not on PATH (no git installed, or a trimmed CI image). This is a build
  environment problem unrelated to the code.
- `git` is on PATH but the directory is not a git repository (a GitHub source zip). This is
  an expected non-git build, and injecting empty values is correct.

Merging both into "no commit" would stop the gate test from telling a broken injection
wiring (a real defect) from a missing git in the environment (environmental), so it would
either report false failures or be skipped unconditionally. `--version` is the only call
that answers "is the executable there" and it does not depend on the cwd.

## `stamps_every_commit`

Decides whether the current commit is a build input (that is, whether `git commit`
triggers a rebuild).

Why it defaults to true only for release / dist: the commit is baked into
`cargo:rustc-env`, so every commit recompiles the kernel and everything that depends on it.
Measured on the development machine:

```text
cargo check -p hifishifter-kernel   0.1 s before the commit (nothing to do) -> ~13 s after
cargo test  -p hifishifter-plugin   plus ~40 s plugin rebuild and ~16 s relink of a 90 MB test binary
```

In the development loop this buys nothing: a debug artifact's identity is the working tree
in your hands, and only shipped artifacts need "which commit is this binary". So release and
dist embed the commit and dirty flag verbatim, and other profiles recompute only when the
source changes.

Cost: in a development build, `git commit` does not rebuild, so the commit in the binary
stays at the last one read when the source last changed. `HFS_BUILD_STAMP=always` restores
the old behaviour (rebuild on every commit); `HFS_BUILD_STAMP=source-only` forces the new one.

## `emit`

Bakes the current commit, dirty flag and GitHub repository link into the binary, for the
About dialog, the log session header and diagnostic bundles, so user logs can be traced to
one exact build.

Cache semantics: the build script's working directory is the package root while `.git` is at
the repository root. The `rerun-if-changed` paths must therefore be the **absolute** paths
resolved by `git rev-parse --absolute-git-dir`. A relative `.git/...` path never exists, the
directive would do nothing, the script would not rerun after a commit, and the hash would
freeze at an old value. The signals declared are:

- `<gitdir>/logs/HEAD` (the reflog, appended on every commit or checkout, the most reliable
  "new commit" signal);
- `<gitdir>/HEAD`, the current branch's ref file and `packed-refs` (refs may be loose or
  packed; in a worktree the branch ref lives in the common dir, so both are declared);
- the `watched` set for the dirty flag.

Once any `rerun-if-changed` is printed, cargo's default "rerun the build script when any
file in the package changes" is replaced, so the caller's own `build.rs` must explicitly
declare its other dependency paths.

### Probe marker

`HIFISHIFTER_GIT_PROBE` is written whether or not git works. The `build_info` gate test uses
it to tell apart:

- `git`: the injection path works and this build obtained a commit;
- `no-git`: the `git` executable is not on PATH (build environment problem, not a defect);
- `not-a-repo`: git exists but the directory is not a repository (source zip, expected).

Without the marker, "no commit" is indistinguishable in tests from "the build script never
ran", and the latter was a real defect in this repository (the kernel crate once had no build
script). Switching whether the commit is a build input must rerun this script immediately
(`rerun-if-env-changed=HFS_BUILD_STAMP`), otherwise the switch only takes effect at the next
source change.

### Degraded build

For a non-git build the script injects empty values and the runtime falls back to the plain
version. It prints no git-related rerun directives, which keeps the existing directive set
unchanged. The degradation must not live only as an empty string in the binary: the build log
carries a searchable `cargo:warning=[build-info]` line, otherwise nobody can tell a source zip
from a build environment without git when the About dialog shows no commit.

### Watching `.git`

`.git` is watched only for builds that are shipped (see `stamps_every_commit`). Those paths
change on every commit, and a change reruns this script and rebuilds the whole crate graph.
Development builds therefore do not declare them: `git commit` is no longer a build event,
a source change still is.
