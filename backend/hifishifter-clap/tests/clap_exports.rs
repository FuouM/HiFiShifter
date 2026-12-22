//! Export-symbol gate of the CLAP artifact: `clap_entry` is the only dynamic-library entry the host
//! must find. Build the artifact first (`cargo build -p hifishifter-clap`), as for
//! `vst3_exports.rs`.
//!
//! Design notes: docs/backend/hifishifter-clap/tests/clap_exports.md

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
                // The editor window code (editor/gui/windows.rs) uses GDI on purpose (background
                // brush, monitor detection, docked positioning); gdi32.dll is a system module.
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
                // The statically linked part of ONNX Runtime's DirectML execution provider: a
                // Windows system component like d3d12 / dxgi, not a shipped third-party DLL. CLAP
                // imports it because turning onnx off degraded fcpe_onnx to a stub; a real F0 is
                // worth one system import.
                | "directml.dll"
                | "bcryptprimitives.dll"
                | "msvcp140.dll"
                | "msvcp140_1.dll"
                | "vcruntime140.dll"
                | "vcruntime140_1.dll"
        )
}
/// The CLAP module is a **single-file** artifact: apart from system libraries it must not import
/// any DLL (stricter than VST3: no third-party DLL ships beside the `.clap`, and a link-time
/// dependency would make the host's `LoadLibrary` fail silently).
#[cfg(target_os = "windows")]
#[test]
fn the_clap_module_imports_nothing_beyond_system_libraries() {
    let artifact = profile_dir().join("hifishifter_clap.dll");
    assert!(
        artifact.is_file(),
        "找不到 {} —— 先跑 cargo build -p hifishifter-clap",
        artifact.display()
    );
    let unexpected: Vec<String> = imported_dlls(&artifact)
        .into_iter()
        .filter(|name| !is_system_module(name))
        .collect();
    assert!(
        unexpected.is_empty(),
        "CLAP 模块导入了非系统 DLL：{unexpected:?}。\n
         `.clap` 是单文件产物，旁边不会放任何第三方 DLL —— 宿主加载会失败。"
    );
}

#[test]
fn the_clap_module_entry_point_is_exported() {
    let target = profile_dir();
    let (name, dll) = if cfg!(windows) {
        ("hifishifter_clap.dll", "hifishifter_clap.dll")
    } else if cfg!(target_os = "macos") {
        ("libhifishifter_clap.dylib", "libhifishifter_clap.dylib")
    } else {
        ("libhifishifter_clap.so", "libhifishifter_clap.so")
    };
    let artifact = target.join(dll);
    assert!(
        artifact.is_file(),
        "缺少 {} —— 先跑 cargo build -p hifishifter-clap",
        artifact.display()
    );
    let output = if cfg!(windows) {
        Command::new("dumpbin")
            .args(["/exports"])
            .arg(&artifact)
            .output()
    } else if cfg!(target_os = "macos") {
        Command::new("nm").args(["-gU"]).arg(&artifact).output()
    } else {
        Command::new("nm")
            .args(["-D", "--defined-only"])
            .arg(&artifact)
            .output()
    }
    .expect("symbol listing tool must run");
    assert!(output.status.success(), "symbol listing failed: {output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("clap_entry"),
        "{name} 没有导出 clap_entry: {text}"
    );
}

/// The artifact **must not export any VST3 module entry**. If they reappear, someone pushed a
/// format shell back into the shared layer (`hifishifter-plugin`).
#[test]
fn the_clap_module_never_exports_vst3_entry_points() {
    let target = profile_dir();
    let dll = if cfg!(windows) {
        "hifishifter_clap.dll"
    } else if cfg!(target_os = "macos") {
        "libhifishifter_clap.dylib"
    } else {
        "libhifishifter_clap.so"
    };
    let artifact = target.join(dll);
    assert!(
        artifact.is_file(),
        "缺少 {} —— 先跑 cargo build -p hifishifter-clap",
        artifact.display()
    );
    let output = if cfg!(windows) {
        Command::new("dumpbin")
            .args(["/exports"])
            .arg(&artifact)
            .output()
    } else {
        Command::new("nm")
            .args(["-D", "--defined-only"])
            .arg(&artifact)
            .output()
    }
    .expect("symbol listing tool must run");
    assert!(output.status.success(), "symbol listing failed: {output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    // All VST3 module entries of the three platforms: InitDll/ExitDll (Windows),
    // ModuleEntry/ModuleExit (Linux), bundleEntry/bundleExit (macOS) and the shared
    // GetPluginFactory. Each must be absent, not just one.
    for symbol in [
        "GetPluginFactory",
        "InitDll",
        "ExitDll",
        "ModuleEntry",
        "ModuleExit",
        "bundleEntry",
        "bundleExit",
    ] {
        assert!(
            !text.contains(symbol),
            "{dll} 导出了 VST3 模块入口 {symbol}：格式壳的实现泄漏回了共享层，\
             每个外壳的产物都会重新带上别人的入口符号"
        );
    }
}

/// **CLAP must link the real FCPE estimator, not the stub of onnx-off builds.** With empty input
/// the stub returns `Err("ONNX feature not compiled")` while the real implementation returns
/// `Ok(vec![])` at `mono.is_empty()`; no session is loaded, no file read, no GPU needed.
#[test]
fn the_clap_module_links_the_real_fcpe_estimator() {
    let result = hifishifter_kernel::fcpe_onnx::infer_f0_hz_f32(
        &[],
        44_100,
        5.0,
        hifishifter_kernel::fcpe_onnx::FCPE_F0_MIN_HZ,
        hifishifter_kernel::fcpe_onnx::FCPE_F0_MAX_HZ,
    );
    assert!(
        result.is_ok(),
        "CLAP 必须启用 hifishifter-plugin/onnx：FCPE stub 产不出音高原线，\
         捕获后的分析会退化为只算电平（{result:?}）"
    );
}
