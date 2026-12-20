//! Shared injection of git build info.
//!
//! Design notes: docs/backend/build-support/git_info.md

use crate::build_git;
use std::path::Path;

/// Runs a git command and returns trimmed stdout; `None` if git is unavailable or fails.
fn git_output(args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Whether the `git` executable itself can run (separate from "ran but not a repository").
fn git_is_runnable() -> bool {
    std::process::Command::new("git")
        .arg("--version")
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false)
}

/// Whether this build treats the current commit as a build input (so `git commit` rebuilds).
///
/// True for release / dist by default; `HFS_BUILD_STAMP=always|source-only` overrides.
fn stamps_every_commit() -> bool {
    match std::env::var("HFS_BUILD_STAMP").ok().as_deref() {
        Some("always") => return true,
        Some("source-only") => return false,
        _ => {}
    }
    matches!(
        std::env::var("PROFILE").as_deref(),
        Ok("release") | Ok("dist")
    )
}

/// Declares rerun-if-changed only for existing paths (missing ones would disturb the cache).
fn declare_rerun_if_exists(path: &Path) {
    if path.exists() {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}

/// Bakes the commit, dirty flag and GitHub repo link into the binary, so user logs can be
/// traced to an exact build. Any printed rerun-if-changed replaces cargo's default, so the
/// caller's build.rs must declare its other dependencies.
pub fn emit(watched: &[&str]) {
    // Always write the probe marker (`git` / `no-git` / `not-a-repo`); the `build_info` gate
    // test relies on it.
    println!("cargo:rerun-if-env-changed=HFS_BUILD_STAMP");
    let runnable = git_is_runnable();

    // Non-git build (e.g. a source zip): inject empty values, print no git rerun directives.
    let Some(full) = git_output(&["rev-parse", "HEAD"]) else {
        let probe = if runnable { "not-a-repo" } else { "no-git" };
        println!("cargo:rustc-env=HIFISHIFTER_GIT_PROBE={}", probe);
        // The build log needs a searchable line, not only empty strings in the binary.
        println!(
            "cargo:warning=[build-info] git probe={}; commit/dirty/repo fields will be empty",
            probe
        );
        println!("cargo:rustc-env=HIFISHIFTER_GIT_COMMIT=");
        println!("cargo:rustc-env=HIFISHIFTER_GIT_COMMIT_SHORT=");
        println!("cargo:rustc-env=HIFISHIFTER_GIT_DIRTY=false");
        println!("cargo:rustc-env=HIFISHIFTER_GIT_REPO_URL=");
        for path in watched {
            declare_rerun_if_exists(Path::new(path));
        }
        return;
    };
    println!("cargo:rustc-env=HIFISHIFTER_GIT_PROBE=git");

    // Absolute git dir; packed-refs lives in the common dir (`--path-format` needs git >= 2.31).
    let git_dir = git_output(&["rev-parse", "--absolute-git-dir"]);
    let common_dir = git_output(&["rev-parse", "--path-format=absolute", "--git-common-dir"]);

    // Watch .git only for shipped builds (see `stamps_every_commit`): these paths change on
    // every commit and each change rebuilds the whole crate graph.
    if stamps_every_commit() {
        if let Some(dir) = &git_dir {
            let dir_path = Path::new(dir);
            for relative in ["HEAD", "logs/HEAD", "packed-refs"] {
                declare_rerun_if_exists(&dir_path.join(relative));
            }
        }
        if let Some(common) = &common_dir {
            declare_rerun_if_exists(&Path::new(common).join("packed-refs"));
        }
        // Current branch ref file (loose refs in the common dir, per-worktree in gitdir).
        if let Some(reference) = git_output(&["rev-parse", "--symbolic-full-name", "HEAD"]) {
            for dir in [&git_dir, &common_dir].into_iter().flatten() {
                declare_rerun_if_exists(&Path::new(dir).join(&reference));
            }
        }
    }
    for path in watched {
        declare_rerun_if_exists(Path::new(path));
    }

    let short = git_output(&["rev-parse", "--short=9", "HEAD"])
        .unwrap_or_else(|| full.chars().take(9).collect());
    let dirty = git_output(&["status", "--porcelain"])
        .map(|status| build_git::is_dirty(&status))
        .unwrap_or(false);
    let repo_url = git_output(&["config", "--get", "remote.origin.url"])
        .and_then(|raw| build_git::normalize_github_remote_url(&raw))
        .unwrap_or_default();

    println!("cargo:rustc-env=HIFISHIFTER_GIT_COMMIT={full}");
    println!("cargo:rustc-env=HIFISHIFTER_GIT_COMMIT_SHORT={short}");
    println!("cargo:rustc-env=HIFISHIFTER_GIT_DIRTY={dirty}");
    println!("cargo:rustc-env=HIFISHIFTER_GIT_REPO_URL={repo_url}");
}
