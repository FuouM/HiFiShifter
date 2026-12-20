//! Security-config guard: pins security criteria that would otherwise fail silently.
//!
//! Design notes: docs/backend/src-tauri/tests/security_config.md

use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    // tests/ -> crate root -> backend/ -> repository root
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("repository root")
        .to_path_buf()
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// Value part of one CSP directive (`script-src a b` -> `a b`); `None` when absent.
///
/// Only splits on `;` and the first space: CSP directive syntax is that simple, and a parser
/// library would hide what is actually compared.
fn directive<'a>(csp: &'a str, name: &str) -> Option<&'a str> {
    csp.split(';').find_map(|part| {
        let part = part.trim();
        let (head, tail) = match part.split_once(' ') {
            Some((head, tail)) => (head, tail.trim()),
            None => (part, ""),
        };
        (head == name).then_some(tail)
    })
}

fn csp_of(config: &serde_json::Value) -> String {
    config["app"]["security"]["csp"]
        .as_str()
        .unwrap_or_else(|| panic!("app.security.csp must be a string, got {config}"))
        .to_string()
}

/// **Invariant: the release CSP keeps its hardened shape (2026-10-26).**
#[test]
fn the_release_csp_keeps_the_hardening_directives() {
    let root = repo_root();
    let text = read(&root.join("backend/src-tauri/tauri.conf.json"));
    let config: serde_json::Value = serde_json::from_str(&text).expect("tauri.conf.json parses");
    let csp = csp_of(&config);

    // 1) script sources are `'self'` only: `data:` / `blob:` would defeat the CSP nonce.
    let script_src = directive(&csp, "script-src").expect("script-src must be declared");
    let tokens: Vec<&str> = script_src.split_whitespace().collect();
    assert_eq!(
        tokens,
        vec!["'self'"],
        "script-src must stay 'self' only (data:/blob: defeat the nonce), got {script_src}"
    );

    // 2) The four directives that contain injection must all be present.
    for name in ["object-src", "base-uri", "frame-src", "form-action"] {
        assert_eq!(
            directive(&csp, name),
            Some("'none'"),
            "{name} must be 'none' in the release CSP: {csp}"
        );
    }

    // 3) The dangerous switches must stay off (they would void both checks above).
    for forbidden in [
        "dangerousDisableAssetCspModification",
        "dangerousRemoteDomainIpcAccess",
    ] {
        assert!(
            !text.contains(forbidden),
            "{forbidden} must not appear in tauri.conf.json"
        );
    }
}

/// **Invariant: the plugin page's own CSP keeps blocking frames and objects.** The plugin page is
/// served by a custom scheme inside the DAW process with no Tauri-injected CSP; this meta is
/// the only policy.
#[test]
fn the_plugin_page_csp_still_blocks_frames_and_objects() {
    let root = repo_root();
    let html = read(&root.join("frontend/plugin.html"));
    for needle in ["frame-src 'none'", "object-src 'none'", "script-src 'self'"] {
        assert!(html.contains(needle), "plugin.html must keep {needle}");
    }
}

/// **Invariant: the dev config carries a CSP and no build entry references it.** It hardcodes
/// `devUrl`, so packaging with it yields an empty-page artifact. Only
/// `scripts/release/version-sources.json` and the plugin's `version_parity` test may reference
/// it; any new reference must be deliberate.
#[test]
fn the_dev_config_never_reaches_a_build() {
    let root = repo_root();
    let dev_config = read(&root.join("backend/src-tauri/tauri.conf.dist-dev.json"));
    let parsed: serde_json::Value = serde_json::from_str(&dev_config).expect("dev config parses");
    assert!(
        parsed["app"]["security"]["csp"].is_string(),
        "the dev config must carry a CSP too: a build with it must not ship unprotected"
    );

    let allowed = [
        "scripts/release/version-sources.json",
        "backend/hifishifter-plugin/tests/version_parity.rs",
        "backend/src-tauri/tests/security_config.rs",
    ];
    let mut offenders = Vec::new();
    for dir in ["scripts", ".github/workflows"] {
        collect_references(&root.join(dir), &root, &mut offenders);
    }
    offenders.retain(|path| !allowed.contains(&path.as_str()));
    assert!(
        offenders.is_empty(),
        "tauri.conf.dist-dev.json is referenced by {offenders:?}; it hardcodes devUrl and must not build a release"
    );
}

/// A release Cargo profile can still be a Tauri development build. Both packaging
/// entry points must query the binary's actual frontend mode, not infer it from
/// its filename, profile, successful compilation or installer extraction.
#[test]
fn packaging_checks_the_executables_actual_frontend_mode() {
    let root = repo_root();
    for relative in [
        "scripts/build/build.ps1",
        "scripts/checks/check-installer.ps1",
    ] {
        let script = read(&root.join(relative));
        assert!(
            script.contains("check-app-build.ps1"),
            "{relative} must verify the App's embedded frontend"
        );
    }
    let checker = read(&root.join("scripts/checks/check-app-build.ps1"));
    for required in [
        "--print-build-info",
        "ui_source",
        "embedded",
        "custom_protocol",
        "debug_assertions",
    ] {
        assert!(
            checker.contains(required),
            "App build check must verify {required}"
        );
    }
    let main = read(&root.join("backend/src-tauri/src/main.rs"));
    assert!(
        main.contains("tauri::is_dev()"),
        "report Tauri's real mode rather than Cargo's optimization profile"
    );
    assert!(
        main.find("--print-build-info") < main.find("ensure_layout_v2()"),
        "build probes must not migrate user profiles or create a GUI"
    );
}

/// Recursively collects files under `dir` that mention the dev config (repo-relative paths).
/// Only scripts, workflows and Rust sources count; docs may mention it.
fn collect_references(dir: &Path, root: &Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_references(&path, root, out);
            continue;
        }
        // The version manifest is .json, so the scan must include json or this reference is missed.
        let relevant = matches!(
            path.extension().and_then(|ext| ext.to_str()),
            Some("ps1" | "sh" | "mjs" | "js" | "yml" | "yaml" | "rs" | "json")
        );
        if !relevant {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if !text.contains("tauri.conf.dist-dev.json") {
            continue;
        }
        if let Ok(relative) = path.strip_prefix(root) {
            out.push(relative.to_string_lossy().replace('\\', "/"));
        }
    }
}
