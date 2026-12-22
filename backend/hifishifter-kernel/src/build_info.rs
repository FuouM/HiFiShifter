//! Build-time git information, baked into the binary by each crate's build.rs via rustc-env.
//!
//! Design notes: docs/backend/hifishifter-kernel/build_info.md

fn non_empty(value: Option<&'static str>) -> Option<&'static str> {
    value.filter(|v| !v.trim().is_empty())
}

pub fn commit_full() -> Option<&'static str> {
    non_empty(option_env!("HIFISHIFTER_GIT_COMMIT"))
}

pub fn commit_short() -> Option<&'static str> {
    non_empty(option_env!("HIFISHIFTER_GIT_COMMIT_SHORT"))
}

pub fn dirty() -> bool {
    option_env!("HIFISHIFTER_GIT_DIRTY") == Some("true")
}

/// GitHub repository URL at build time (normalized from remote.origin.url); None when the
/// upstream is not GitHub or the build is not a git build.
pub fn repo_url() -> Option<&'static str> {
    non_empty(option_env!("HIFISHIFTER_GIT_REPO_URL"))
}

/// Result of the build-time git probe: `Some("git")` (a commit was found), `Some("no-git")`
/// (`git` not on PATH, a build environment issue), `Some("not-a-repo")` (source zip, expected)
/// or `None` (no build script injected the variable at all).
pub fn probe() -> Option<&'static str> {
    non_empty(option_env!("HIFISHIFTER_GIT_PROBE"))
}

/// User-visible version string:
/// `0.1.0-beta.14` / `0.1.0-beta.14 (34d4ac89)` / `0.1.0-beta.14 (34d4ac89 dirty)`.
pub fn display_version(version: &str) -> String {
    match commit_short() {
        Some(short) if dirty() => format!("{version} ({short} dirty)"),
        Some(short) => format!("{version} ({short})"),
        None => version.to_string(),
    }
}

/// Build identity object shared by the About dialog and the diagnostics export, so the
/// plugin's `get_about_info` and the app's stay field-for-field identical. `host` is a
/// human-readable form tag (e.g. `ARA plugin`; the app passes an empty string or its own tag).
pub fn about_payload(host: &str, version: &str) -> serde_json::Value {
    serde_json::json!({
        "version": version,
        "commit": commit_full(),
        "commitShort": commit_short(),
        "dirty": dirty(),
        "repoUrl": repo_url(),
        "host": host,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The payload must carry every key the frontend `AboutDialog` reads (a missing key is
    /// not an error there, the field just stays empty).
    #[test]
    fn about_payload_carries_every_key_the_dialog_reads() {
        let payload = about_payload("VST3 / ARA plug-in", "1.2.3");
        for key in [
            "version",
            "commit",
            "commitShort",
            "dirty",
            "repoUrl",
            "host",
        ] {
            assert!(
                payload.get(key).is_some(),
                "about_payload 缺少键 `{key}`：前端 AboutDialog 会静默显示为空"
            );
        }
        assert_eq!(payload["version"], "1.2.3");
        assert_eq!(payload["host"], "VST3 / ARA plug-in");
    }

    #[test]
    fn display_version_starts_with_the_given_version() {
        assert!(display_version("1.2.3").starts_with("1.2.3"));
    }

    /// The git build identity must actually reach the kernel compilation unit (`rustc-env` is
    /// injected per crate, so the kernel's own build.rs must call `git_info::emit`; the key
    /// test above cannot pin values). A source-zip build has no `.git`, where "no commit" is
    /// correct, hence the probe-based branches below.
    #[test]
    fn the_git_identity_reaches_the_kernel_crate() {
        // Step one: the wiring must exist. `None` can only mean no build script injected the
        // variable, i.e. the kernel build.rs never calls `git_info::emit`. Environment-
        // independent, so it is the strongest gate.
        let probe = probe().expect(
            "HIFISHIFTER_GIT_PROBE 未定义 —— 内核 crate 的 build.rs 没有调用 \
             git_info::emit（这正是 commit 长期为空的根因）",
        );

        match probe {
            // No git in the build environment: not a failure, but the empty path must still be
            // self-consistent (else the runtime would show half an identity).
            "no-git" => {
                assert!(commit_full().is_none(), "git 不可用时不得有 commit");
                assert!(!dirty(), "git 不可用时不得声称工作区是脏的");
            }
            // Source zip: expected; the runtime falls back to the plain version.
            "not-a-repo" => {
                assert!(commit_full().is_none(), "非 git 构建不得有 commit");
                assert_eq!(
                    display_version("9.9.9"),
                    "9.9.9",
                    "非 git 构建的展示串必须回退成纯版本号"
                );
            }
            // Normal git build: all four fields must be present.
            "git" => {
                let full = commit_full().expect("probe=git 但 commit 为空");
                let short = commit_short().expect("probe=git 但短 commit 为空");
                assert!(
                    full.starts_with(short),
                    "短 commit 必须是完整 commit 的前缀（两者应由同一次 rev-parse 派生）"
                );
                assert!(
                    display_version("9.9.9").starts_with("9.9.9 ("),
                    "git 构建的展示串必须带上 commit 后缀"
                );
            }
            other => panic!("未知的 git probe 取值 {other:?}"),
        }
    }
}
