//! Guard of the VST3 module entries: the exported entry symbols must exist and be spelled right.
//! A host that cannot find an entry symbol reports no error, only "0 classes", the same symptom as
//! a misspelled symbol or a wrong IID layout, so every platform entry list is pinned here.
//!
//! Precondition: run `cargo build -p hifishifter-vst3` first (`cargo test` does not produce the
//! cdylib).

use std::path::{Path, PathBuf};
use std::process::Command;

/// The cargo profile directory the cdylib is built into: the parent of the `deps/`
/// directory that holds this test binary. It follows `--target`, `build.target` and
/// `CARGO_TARGET_DIR`, which a hard-coded `target/debug` does not.
fn profile_dir() -> PathBuf {
    let exe = std::env::current_exe().expect("test binary path");
    exe.parent()
        .and_then(Path::parent)
        .expect("test binary lives in <profile>/deps")
        .to_path_buf()
}

/// Module artifact file name per platform.
fn module_file_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "hifishifter_vst3.dll"
    } else if cfg!(target_os = "macos") {
        "libhifishifter_vst3.dylib"
    } else {
        "libhifishifter_vst3.so"
    }
}

/// Entry list per platform.
///
/// - Windows: `InitDll` / `ExitDll` (called explicitly after `LoadLibrary`).
/// - Linux: `ModuleEntry` / `ModuleExit` (looked up by the SDK `module_linux.cpp`).
/// - macOS: `bundleEntry` / `bundleExit` (the CFBundle way).
///
/// `GetPluginFactory` is needed on all three platforms: the only strictly required symbol.
fn expected_entry_points() -> &'static [&'static str] {
    if cfg!(target_os = "windows") {
        &["GetPluginFactory", "InitDll", "ExitDll"]
    } else if cfg!(target_os = "macos") {
        &["GetPluginFactory", "bundleEntry", "bundleExit"]
    } else {
        &["GetPluginFactory", "ModuleEntry", "ModuleExit"]
    }
}

/// Lists the dynamic export table.
#[cfg(target_os = "windows")]
fn exported_symbols(artifact: &Path) -> String {
    let output = Command::new("dumpbin")
        .args(["/exports", artifact.to_str().unwrap()])
        .output()
        .expect("需要 MSVC 的 dumpbin（先点源 scripts/env/msvc-env.ps1）");
    assert!(output.status.success(), "dumpbin 失败: {output:?}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[cfg(target_os = "linux")]
fn exported_symbols(artifact: &Path) -> String {
    let output = Command::new("nm")
        .args(["-D", "--defined-only", artifact.to_str().unwrap()])
        .output()
        .expect("需要 nm（binutils）");
    assert!(output.status.success(), "nm 失败: {output:?}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[cfg(target_os = "macos")]
fn exported_symbols(artifact: &Path) -> String {
    let output = Command::new("nm")
        .args(["-gU", artifact.to_str().unwrap()])
        .output()
        .expect("需要 nm（Xcode Command Line Tools）");
    assert!(output.status.success(), "nm 失败: {output:?}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Parses `dumpbin /dependents`: extracts the imported DLL names (lowercase).
#[cfg(target_os = "windows")]
fn imported_dlls(artifact: &Path) -> Vec<String> {
    let output = Command::new("dumpbin")
        .args(["/dependents"])
        .arg(artifact)
        .output()
        .expect("需要 MSVC 的 dumpbin（先点源 scripts/env/msvc-env.ps1）");
    assert!(
        output.status.success(),
        "dumpbin /dependents 失败: {output:?}"
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let name = line.trim();
            (name.len() > 4
                && name.to_ascii_lowercase().ends_with(".dll")
                && !name.contains(char::is_whitespace))
            .then(|| name.to_ascii_lowercase())
        })
        .collect()
}

/// Windows system modules (including the CRT and the api-ms-win-* forwarders).
#[cfg(target_os = "windows")]
fn is_system_module(name: &str) -> bool {
    name.starts_with("api-ms-win-")
        || matches!(
            name,
            "kernel32.dll"
                | "user32.dll"
                | "gdi32.dll"
                | "ole32.dll"
                | "oleaut32.dll"
                | "shell32.dll"
                | "advapi32.dll"
                | "combase.dll"
                | "ntdll.dll"
                | "dbghelp.dll"
                | "setupapi.dll"
                | "d3d12.dll"
                | "dxgi.dll"
                | "bcryptprimitives.dll"
                | "msvcp140.dll"
                | "msvcp140_1.dll"
                | "vcruntime140.dll"
                | "vcruntime140_1.dll"
        )
}
/// All runtime dependencies of the engine must be in the packaging whitelist. `InitDll` returning
/// false is the only on-site symptom of "the plugin vanished in the host" while the real cause (an
/// imported DLL that is not shipped) leaves no trace in host logs, since the `guard_ffi` logger is
/// not installed yet. Any new link-time dependency must also enter the copy whitelist of
/// `build.ps1`, or not be added.
#[cfg(target_os = "windows")]
#[test]
fn the_engine_only_imports_dlls_the_bundle_ships() {
    let artifact = profile_dir().join(module_file_name());
    assert!(
        artifact.is_file(),
        "找不到 {} —— 先跑 cargo build -p hifishifter-vst3",
        artifact.display()
    );
    // Matches the `foreach ($dll in ...)` whitelist of `scripts/build/build.ps1` verbatim.
    const SHIPPED: &[&str] = &["soundtouchdll.dll", "directml.dll", "onnxruntime.dll"];
    let unexpected: Vec<String> = imported_dlls(&artifact)
        .into_iter()
        .filter(|name| !is_system_module(name) && !SHIPPED.contains(&name.as_str()))
        .collect();
    assert!(
        unexpected.is_empty(),
        "引擎导入了没有随包分发的 DLL：{unexpected:?}。\n
         要么把它加进 build.ps1 的拷贝白名单，要么关掉引入它的 feature —— \n
         宿主的 LoadLibrary 会直接失败，表现是 InitDll 返回 false，日志里没有任何原因。"
    );
}

#[test]
fn the_vst3_module_entry_points_are_exported() {
    let artifact = profile_dir().join(module_file_name());
    assert!(
        artifact.is_file(),
        "找不到 {} —— 先跑 `cargo build -p hifishifter-vst3` 再跑测试（cdylib 不由 cargo test 产出）",
        artifact.display()
    );

    let text = exported_symbols(&artifact);
    for name in expected_entry_points() {
        assert!(text.contains(name), "缺少 VST3 导出符号 `{name}`：\n{text}");
    }
}
