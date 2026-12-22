//! Native dependency build of the kernel (WORLD, Signalsmith Stretch, SoundTouchDLL, vslib)
//! and injection of the build identity.
//!
//! Design notes: docs/backend/hifishifter-kernel/build.md

use hifishifter_build_support::{git_info, product_version};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

/// Third-party native source directory. `third_party/` still lives in the app crate (see the
/// docs page); the build script's working directory is the package root, so this relative
/// path reaches it. A build-time coupling only.
const THIRD_PARTY: &str = "../src-tauri/third_party";

/// The single build root shared by all native dependencies (`<target>/hfs-native`), derived
/// from `OUT_DIR` (`<target>/<profile>/build/<pkg>-<hash>/out`, four levels up). Not `OUT_DIR`
/// itself, so switching cargo subcommands does not recompile the C++ (see the docs page).
fn native_build_root() -> PathBuf {
    let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR not set");
    Path::new(&out_dir)
        .ancestors()
        .nth(4)
        .expect("[kernel-native] unexpected OUT_DIR depth")
        .join("hfs-native")
}

fn target_slug() -> String {
    std::env::var("TARGET").unwrap_or_else(|_| "unknown".to_string())
}

/// The **target** operating system. Never `cfg!(target_os)`: a build script is compiled for
/// the host, so that answers "where am I building", not "for whom" (cross-builds would skip
/// `-fPIC`); the only correct source is cargo's `CARGO_CFG_TARGET_OS`.
fn target_os() -> String {
    std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default()
}

/// The **target** architecture in CMake's Apple spelling (Rust `aarch64`, CMake `arm64`).
/// We must pass it ourselves because `cmake` is spawned directly, without the `cmake` crate
/// (see the docs page).
fn cmake_apple_arch() -> String {
    match std::env::var("CARGO_CFG_TARGET_ARCH")
        .unwrap_or_default()
        .as_str()
    {
        "aarch64" => "arm64".to_string(),
        other => other.to_string(),
    }
}

/// Whether the target is mobile (Android / iOS). SoundTouchDLL (CMake desktop dynamic
/// library) and vslib (closed Windows DLL) are desktop-only; mobile keeps only WORLD and
/// Signalsmith, which the NDK clang builds.
fn is_mobile_target() -> bool {
    matches!(target_os().as_str(), "android" | "ios")
}

fn main() {
    // Build identity: MUST run before any early return. The skip switch only skips the native
    // libraries; the identity is a millisecond `git` query, and skipping it would give CI
    // type-check builds a `build_info` without a commit. This is the single injection point.
    // Watch set is `src` only: the dirty flag answers "which commit is this binary", and
    // watching unrelated directories would make it always dirty.
    git_info::emit(&["src"]);
    product_version::emit(
        &std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        env!("CARGO_PKG_VERSION"),
    );

    // Same skip switch as the app's build.rs (CI type checks can skip native builds). The
    // `rerun-if-env-changed` lines are required, or a normal build after a skipped type check
    // would reuse the artifact without native libraries and fail at link time.
    println!("cargo:rerun-if-env-changed=HIFISHIFTER_SKIP_NATIVE_BUILD");
    println!("cargo:rerun-if-env-changed=HIFISHIFTER_OFFLINE");
    println!("cargo:rerun-if-env-changed=HIFISHIFTER_SDK_MIRROR");
    let skip_native = std::env::var("HIFISHIFTER_SKIP_NATIVE_BUILD").unwrap_or_default();
    if skip_native == "1" {
        println!(
            "cargo:warning=[kernel-native] Skipping native library builds (HIFISHIFTER_SKIP_NATIVE_BUILD=1)"
        );
        return;
    }

    build_signalsmith_stretch();
    build_soundtouch();
    build_vslib();
    build_world_static();
}

/// Builds the WORLD vocoder as a static library. It lives with the kernel because
/// `world_vocoder` / `streaming_world` / `renderer::world` call its C++ symbols (see the docs
/// page).
fn build_world_static() {
    let world_src_dir = format!("{}/world-static/World/src", THIRD_PARTY);
    let world_src_path = Path::new(&world_src_dir);

    if !world_src_path.exists() {
        eprintln!("\n========================================");
        eprintln!("ERROR: WORLD source code not found!");
        eprintln!("========================================");
        eprintln!("\nExpected location: {}", world_src_path.display());
        eprintln!("\nTo fix this, run:");
        eprintln!("  cd backend/src-tauri/third_party/world-static");
        eprintln!("  git clone https://github.com/mmorise/World.git");
        eprintln!("========================================\n");
        panic!("WORLD sources missing. See error message above for instructions.");
    }

    let required_files = [
        "cheaptrick.cpp",
        "codec.cpp",
        "common.cpp",
        "d4c.cpp",
        "dio.cpp",
        "fft.cpp",
        "harvest.cpp",
        "matlabfunctions.cpp",
        "stonemask.cpp",
        "synthesis.cpp",
        "synthesisrealtime.cpp",
    ];

    for file in &required_files {
        let file_path = world_src_path.join(file);
        if !file_path.exists() {
            panic!(
                "Required WORLD source file not found: {}",
                file_path.display()
            );
        }
    }

    println!("cargo:rerun-if-changed={}", world_src_dir);

    let mut world = cc::Build::new();
    let shared = native_build_root().join("world");
    std::fs::create_dir_all(&shared).expect("[world] failed to create the shared build root");
    world.out_dir(&shared);
    world.cpp(true).include(&world_src_dir).files(
        required_files
            .iter()
            .map(|f| format!("{}/{}", world_src_dir, f)),
    );

    // C++ standard flags per compiler family (same pattern as the sstretch build): MSVC `cl`
    // ignores GCC-style `-std:c++11` with warning D9002 and defaults to >= C++14 anyway.
    if world.get_compiler().is_like_msvc() {
        world.flag("/std:c++14");
        world.flag("/utf-8");
    } else {
        world.flag("-std=c++11");
    }

    world.compile("world");

    println!("cargo:rustc-link-lib=static=world");
}

/// Links the import library of vslib (closed source, Windows only) and puts the DLL in the
/// target directory. It lives with the kernel for the same link-time reason as SoundTouch.
fn build_vslib() {
    if !cfg!(feature = "vslib") {
        return;
    }

    // Only link/copy for x86_64 Windows targets. Non-target platforms should
    // not require third_party/vslib assets to exist.
    let target = std::env::var("TARGET").unwrap_or_default();
    let target_lc = target.to_lowercase();
    if !(target_lc.contains("windows") && target_lc.contains("x86_64")) {
        println!(
            "cargo:warning=[vslib] target '{}' not an x86_64 Windows target; skipping link/copy of vslib_x64",
            target
        );
        return;
    }

    let lib_dir = Path::new(THIRD_PARTY).join("vslib");

    if !lib_dir.exists() {
        panic!(
            "[vslib] third_party/vslib/ not found. \
             Place vslib_x64.dll and vslib_x64.lib there."
        );
    }

    let abs = lib_dir
        .canonicalize()
        .expect("[vslib] failed to canonicalize third_party/vslib path");

    println!("cargo:rerun-if-changed={}/vslib_x64.lib", lib_dir.display());
    println!("cargo:rerun-if-changed={}/vslib_x64.dll", lib_dir.display());

    println!("cargo:rustc-link-search=native={}", abs.display());
    println!("cargo:rustc-link-lib=dylib=vslib_x64");

    // OUT_DIR = .../target/<profile>/build/<pkg>/out  →  4 levels up = target/<profile>/
    if let Ok(out_dir) = std::env::var("OUT_DIR") {
        let dll_src = lib_dir.join("vslib_x64.dll");
        let target_dir = Path::new(&out_dir)
            .ancestors()
            .nth(3)
            .expect("[vslib] unexpected OUT_DIR depth");
        let dll_dst = target_dir.join("vslib_x64.dll");
        if let Err(e) = std::fs::copy(&dll_src, &dll_dst) {
            println!(
                "cargo:warning=[vslib] could not copy DLL to {}: {}",
                dll_dst.display(),
                e
            );
        }
        // Test executables live in target/<profile>/deps/, where the loader
        // looks for DLLs; copy there as well or cargo test cannot start.
        let deps_dir = target_dir.join("deps");
        let _ = std::fs::create_dir_all(&deps_dir);
        let dll_dst_deps = deps_dir.join("vslib_x64.dll");
        if dll_dst_deps != dll_dst {
            let _ = std::fs::copy(&dll_src, &dll_dst_deps);
        }
    } else {
        println!("cargo:warning=[vslib] OUT_DIR not set; skipping DLL copy")
    }
}

/// Compiles the C wrapper of Signalsmith Stretch and links it statically.
fn build_signalsmith_stretch() {
    let ss_base = format!("{}/signalsmith-stretch", THIRD_PARTY);
    let ss_lib_dir = format!("{}/signalsmith-stretch", ss_base);
    let ss_wrapper = format!("{}/sstretch-c.cpp", ss_base);
    let ss_lib_path = Path::new(&ss_lib_dir);

    if !ss_lib_path.exists() {
        eprintln!("\n========================================");
        eprintln!("ERROR: Signalsmith Stretch source code not found!");
        eprintln!("========================================");
        eprintln!("\nExpected location: {}", ss_lib_path.display());
        eprintln!("\nTo fix this, run:");
        eprintln!("  cd backend/src-tauri/third_party/signalsmith-stretch");
        eprintln!("  git clone --depth 1 https://github.com/Signalsmith-Audio/signalsmith-stretch.git signalsmith-stretch");
        eprintln!("  git clone --depth 1 https://github.com/Signalsmith-Audio/linear.git signalsmith-stretch/signalsmith-linear");
        eprintln!("========================================\n");
        panic!("Signalsmith Stretch sources missing. See error message above for instructions.");
    }

    let linear_dir = format!("{}/signalsmith-linear", ss_lib_dir);
    if !Path::new(&linear_dir).exists() {
        eprintln!("\n========================================");
        eprintln!("ERROR: Signalsmith Linear (STFT dependency) not found!");
        eprintln!("========================================");
        eprintln!("\nExpected location: {}", linear_dir);
        eprintln!("\nTo fix this, run:");
        eprintln!(
            "  git clone --depth 1 https://github.com/Signalsmith-Audio/linear.git {}",
            linear_dir
        );
        eprintln!("========================================\n");
        panic!("Signalsmith Linear missing. See error message above for instructions.");
    }

    let stretch_h = format!("{}/signalsmith-stretch.h", ss_lib_dir);
    if !Path::new(&stretch_h).exists() {
        panic!("signalsmith-stretch.h not found at {}", stretch_h);
    }

    println!("cargo:rerun-if-changed={}", ss_base);

    let mut build = cc::Build::new();
    let shared = native_build_root().join("signalsmith");
    std::fs::create_dir_all(&shared).expect("[sstretch] failed to create the shared build root");
    build.out_dir(&shared);
    build
        .cpp(true)
        .warnings(false)
        .include(&ss_lib_dir)
        .include(&linear_dir)
        .include(&ss_base)
        // Only our C wrapper needs compiling; the stretch library itself is header-only.
        .file(&ss_wrapper);

    let compiler = build.get_compiler();
    if compiler.is_like_msvc() {
        build.flag("/EHsc");
        build.flag("/std:c++14");
        build.define("NOMINMAX", None);
        build.flag("/O2");
        build.flag("/utf-8");
    } else {
        build.flag("-std=c++14");
        if target_os() != "windows" {
            build.flag("-fPIC");
        }
        build.flag("-O2");
    }

    build.compile("signalsmith_stretch");

    println!("cargo:rustc-link-lib=static=signalsmith_stretch");
}

/// SoundTouch supply-chain pin: the `soundtouch` section of `scripts/env/plugin-sdks.json` is
/// the single source of truth (the same manifest as the ARA/VST3 SDK pins). The checkout HEAD
/// is verified against it, and build.rs modifies no upstream file (see the docs page).
const SOUNDTOUCH_PIN_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../scripts/env/plugin-sdks.json"
));

fn soundtouch_pinned_commit() -> String {
    // No serde_json in build.rs (build-dependencies only has cc): the manifest is a controlled
    // file with the soundtouch section last, so take the first "commit" value after the marker.
    let section = SOUNDTOUCH_PIN_JSON
        .split("\"soundtouch\"")
        .nth(1)
        .expect("scripts/env/plugin-sdks.json must contain a soundtouch section");
    let rest = section
        .split("\"commit\": \"")
        .nth(1)
        .expect("soundtouch section must pin a commit");
    rest.split('"')
        .next()
        .expect("soundtouch commit value")
        .to_string()
}

/// Verifies the SoundTouch checkout: HEAD must be the pinned commit and the tracked **sources
/// unmodified** (only tracked source is checked; the DLL written back in Step 5 is a product).
/// A checkout without `.git` (offline mirror import) cannot be checked: skipped with a warning.
fn verify_soundtouch_checkout(st_src_path: &Path) {
    let pinned = soundtouch_pinned_commit();
    if !st_src_path.join(".git").exists() {
        println!("cargo:warning=[soundtouch] source has no .git; skipping pin and pristine checks");
        return;
    }
    // safe.directory=*: the checkout may come from another user/WSL (dubious ownership); this
    // is a read-only HEAD metadata query, so relaxing the check adds no execution surface.
    let output = Command::new("git")
        .args([
            "-c",
            "safe.directory=*",
            "-C",
            st_src_path.to_str().expect("[soundtouch] src path"),
            "rev-parse",
            "HEAD",
        ])
        .output()
        .expect("[soundtouch] failed to run git rev-parse");
    let head = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if !output.status.success() || head != pinned {
        panic!(
            "[soundtouch] checkout HEAD {head} does not match the pinned commit {pinned} \
             (scripts/env/plugin-sdks.json). Delete the checkout and rebuild to re-clone the \
             pinned revision - a retagged upstream must never reach audio code silently."
        );
    }
    println!("cargo:warning=[soundtouch] pin verified: {head}");

    let dirty = Command::new("git")
        .args([
            "-c",
            "safe.directory=*",
            "-C",
            st_src_path.to_str().expect("[soundtouch] src path"),
            "status",
            "--porcelain",
            "--untracked-files=no",
            "--",
            "source",
            "include",
            "CMakeLists.txt",
        ])
        .output()
        .expect("[soundtouch] failed to run git status");
    let dirty = String::from_utf8_lossy(&dirty.stdout).trim().to_string();
    if !dirty.is_empty() {
        panic!(
            "[soundtouch] checkout is not pristine - these tracked source files were modified:\n{dirty}\n\
             The shipped SoundTouchDLL must be built from unmodified upstream source (that is why \
             only COPYING.LGPL-2.1 ships, with no change notice). Delete the checkout \
             (backend/src-tauri/third_party/soundtouch-static/soundtouch) and rebuild to re-clone \
             the pinned revision."
        );
    }
    println!("cargo:warning=[soundtouch] checkout is pristine (upstream sources unmodified)");
}

/// Local SDK mirror root: `HIFISHIFTER_SDK_MIRROR`, else `third_party/sdk-mirror` at the repo
/// root. Re-implemented here because build.rs cannot dot-source `scripts/env/sdk-env.ps1`
/// (`Get-SdkMirrorRoot`); the two defaults MUST stay equal.
fn sdk_mirror_root() -> PathBuf {
    if let Ok(dir) = std::env::var("HIFISHIFTER_SDK_MIRROR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("third_party")
        .join("sdk-mirror")
}

/// Whether network access for third-party sources is forbidden (`-Offline` sets
/// `HIFISHIFTER_OFFLINE`).
fn sdk_offline_requested() -> bool {
    matches!(
        std::env::var("HIFISHIFTER_OFFLINE")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// Recursively copies a directory tree (imports from the local mirror instead of cloning);
/// symlinks are dereferenced by target type.
fn copy_dir_tree(source: &Path, destination: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(destination)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let target = destination.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir_tree(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Stand-in for MFC's `afxres.h` (build-time include shim for the resource compiler). Only
/// the compiler's search path changes, so the SoundTouch tree stays byte-identical to upstream
/// (see the docs page). `IDC_STATIC` is `-1`, as in the real header.
const RC_SHIM_AFXRES_H: &str = r#"/* Generated at build time by backend/hifishifter-kernel/build.rs - do not edit.
 *
 * Stand-in for the MFC header that SoundTouch's SoundTouchDLL.rc includes.
 * The SoundTouch source tree stays byte-for-byte identical to upstream 2.3.3;
 * this directory is only added to the resource compiler's include path.
 */
#ifndef HFS_RC_SHIM_AFXRES_H
#define HFS_RC_SHIM_AFXRES_H

#include <windows.h>

#ifndef IDC_STATIC
#define IDC_STATIC -1
#endif

#endif /* HFS_RC_SHIM_AFXRES_H */
"#;

fn build_soundtouch() {
    // Three early returns (order matters): (1) mobile targets have no CMake toolchain and no
    // packaging location for the desktop DLL; (2) the `soundtouch` feature is an optional
    // runtime dependency (loaded by libloading, see soundtouch.rs), so when off, cmake and the
    // network clone must not run; (3) the skip switch is handled by main().
    if is_mobile_target() {
        println!(
            "cargo:warning=[soundtouch] target {} is mobile; skipping SoundTouchDLL (desktop-only)",
            target_os()
        );
        return;
    }
    if std::env::var_os("CARGO_FEATURE_SOUNDTOUCH").is_none() {
        println!(
            "cargo:warning=[soundtouch] feature 'soundtouch' is off; skipping SoundTouchDLL build"
        );
        return;
    }

    println!("cargo:warning=[kernel-native] starting build_soundtouch...");

    let st_src = format!("{}/soundtouch-static/soundtouch", THIRD_PARTY);

    // Watch only the real inputs, never the tree we write into: Step 5 writes the built DLL
    // back to the tree root, so watching the whole tree would re-run cmake on every cargo
    // invocation (see the docs page). The write-back is outside the watch set.
    for input in ["source", "include", "CMakeLists.txt"] {
        println!("cargo:rerun-if-changed={}/{}", st_src, input);
    }

    let st_src_path = Path::new(&st_src);
    if !st_src_path.join("CMakeLists.txt").exists() {
        let mirror_entry = sdk_mirror_root().join("soundtouch");
        if mirror_entry.join("CMakeLists.txt").exists() {
            // Local mirror first: offline machines get sources without network (see
            // scripts/setup/export-sdk-mirror.ps1).
            println!(
                "cargo:warning=[soundtouch] importing source from the local mirror: {}",
                mirror_entry.display()
            );
            if st_src_path.exists() {
                let _ = std::fs::remove_dir_all(st_src_path);
            }
            let parent = st_src_path
                .parent()
                .expect("[soundtouch] invalid source path");
            let _ = std::fs::create_dir_all(parent);
            copy_dir_tree(&mirror_entry, st_src_path)
                .expect("[soundtouch] failed to import source from the local mirror");
            println!("cargo:warning=[soundtouch] SoundTouch source imported from the mirror");
            verify_soundtouch_checkout(st_src_path);
        } else if sdk_offline_requested() {
            eprintln!("\n========================================");
            eprintln!("ERROR: SoundTouch source is missing and offline mode is on!");
            eprintln!("========================================");
            eprintln!("\nHIFISHIFTER_OFFLINE forbids cloning from the network.");
            eprintln!("Provide it via a local SDK mirror instead:");
            eprintln!("  set HIFISHIFTER_SDK_MIRROR=<dir containing a soundtouch/ entry>");
            eprintln!(
                "(create the mirror with scripts/setup/export-sdk-mirror.ps1 on a networked machine)."
            );
            eprintln!("========================================\n");
            panic!("SoundTouch source unavailable offline. See the message above.");
        } else {
            println!("cargo:warning=[soundtouch] SoundTouch source not found, auto-cloning...");
            if st_src_path.exists() {
                let _ = std::fs::remove_dir_all(st_src_path);
            }
            let parent = st_src_path
                .parent()
                .expect("[soundtouch] invalid source path");
            let _ = std::fs::create_dir_all(parent);

            let mut clone = Command::new("git");
            clone.args([
                "clone",
                "--depth",
                "1",
                "--branch",
                "2.3.3",
                "https://codeberg.org/soundtouch/soundtouch.git",
                "soundtouch",
            ]);
            clone.current_dir(parent);

            let status = clone
                .status()
                .expect("[soundtouch] failed to run git clone");
            if !status.success() {
                eprintln!("\n========================================");
                eprintln!("ERROR: Failed to auto-clone SoundTouch source!");
                eprintln!("========================================");
                eprintln!("\nPlease clone manually:");
                eprintln!("  cd backend/src-tauri/third_party/soundtouch-static");
                eprintln!("  git clone --depth 1 --branch 2.3.3 https://codeberg.org/soundtouch/soundtouch.git soundtouch");
                eprintln!("========================================\n");
                panic!("SoundTouch source clone failed. See error message above for instructions.");
            }
            println!("cargo:warning=[soundtouch] SoundTouch source cloned successfully");
            verify_soundtouch_checkout(st_src_path);
        }
    } else {
        verify_soundtouch_checkout(st_src_path);
    }

    // Only re-run if build.rs itself changes - the SoundTouch source tree is written to
    // during the build (cmake outputs, the built DLL copied back to its root) which would
    // cause an infinite rebuild loop.
    println!("cargo:rerun-if-changed=build.rs");

    let target = std::env::var("TARGET").unwrap_or_default();
    let target_os = std::env::var("CARGO_CFG_TARGET_OS")
        .unwrap_or_else(|_| target.split('-').nth(2).unwrap_or_default().to_string());
    println!(
        "cargo:warning=[soundtouch] TARGET={} TARGET_OS={}",
        target, target_os
    );

    let is_windows = target_os == "windows";
    let is_apple = target_os == "macos";

    println!(
        "cargo:warning=[soundtouch] is_windows={} is_apple={}",
        is_windows, is_apple
    );

    // The generator must be pinned explicitly: once CMakeCache.txt exists, CMake reuses its
    // CMAKE_GENERATOR:INTERNAL and ignores later environment changes. So: declare the variable
    // for rerun, pass the generator via -G, and rebuild when the cache disagrees.
    println!("cargo:rerun-if-env-changed=CMAKE_GENERATOR");
    let requested_generator = std::env::var("CMAKE_GENERATOR")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        // With no environment variable pin a definite answer on Windows: the shared build
        // directory is reused across processes, and an unpinned generator would flip between
        // Ninja and NMake. nmake ships with MSVC, so it is the default; other platforms keep
        // the cmake default.
        .or_else(|| is_windows.then(|| "NMake Makefiles".to_string()));

    let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR not set");
    // Not under OUT_DIR (see `native_build_root`): the shared location rebuilds only when
    // sources/flags/generator really change. The directory name carries the generator so a
    // Ninja <-> NMake switch keeps both trees.
    let generator_key = requested_generator
        .as_deref()
        .map(|value| value.replace(' ', "-").to_lowercase())
        .unwrap_or_else(|| "default".to_string());
    let build_dir =
        native_build_root().join(format!("soundtouch-{}-{}", target_slug(), generator_key));
    println!(
        "cargo:warning=[soundtouch] build_dir={}",
        build_dir.display()
    );

    // Include shim for the resource script: only Windows compiles .rc. The content must be
    // byte-stable and is not rewritten when equal, so rc.exe's dependency timestamp is not
    // refreshed needlessly.
    let rc_shim_dir = Path::new(&out_dir).join("soundtouch_rc_shim");
    if is_windows {
        let shim_header = rc_shim_dir.join("afxres.h");
        if std::fs::read_to_string(&shim_header).ok().as_deref() != Some(RC_SHIM_AFXRES_H) {
            std::fs::create_dir_all(&rc_shim_dir)
                .expect("[soundtouch] failed to create the RC include shim directory");
            std::fs::write(&shim_header, RC_SHIM_AFXRES_H)
                .expect("[soundtouch] failed to write the RC include shim");
            println!(
                "cargo:warning=[soundtouch] wrote RC include shim: {}",
                shim_header.display()
            );
        }
    }

    let cache_path = build_dir.join("CMakeCache.txt");
    // A non-empty directory without CMakeCache.txt is not a usable CMake tree (the remains of
    // an interrupted or partly deleted configure make nmake fail with U1073 and no hint about
    // a broken cache). The only criterion: a directory without a cache must not be reused.
    if !cache_path.is_file() && has_entries(&build_dir) {
        println!(
            "cargo:warning=[soundtouch] {} is a build tree without CMakeCache.txt (an interrupted configure); wiping it",
            build_dir.display()
        );
        remove_tree(&build_dir);
    }

    if let Some(generator) = requested_generator.as_deref() {
        let cached = std::fs::read_to_string(&cache_path).ok();
        let cached_generator = cached.as_deref().and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix("CMAKE_GENERATOR:INTERNAL="))
        });
        if cached_generator.is_some_and(|value| value != generator) {
            println!(
                "cargo:warning=[soundtouch] generator changed from {} to {}; reconfiguring",
                cached_generator.unwrap_or("unknown"),
                generator
            );
            remove_tree(&build_dir);
        }
    }

    // No need to ask cmake when already up to date: the build script re-runs on every
    // `git commit` / `src/` change, and this is its only subprocess work; three stats answer
    // "needed?" (0.5-1.5 s down to 0.1 ms).
    let apple_arch = is_apple.then(cmake_apple_arch);
    if soundtouch_is_fresh(
        &build_dir,
        st_src_path,
        requested_generator.as_deref(),
        is_windows,
        is_apple,
        apple_arch.as_deref(),
    ) {
        println!(
            "cargo:warning=[soundtouch] reusing {} (up to date)",
            build_dir.display()
        );
    } else {
        // Retry once: the criterion above stops leftover directories but not a configure
        // interrupted midway; wiping and retrying turns such leftovers into a successful build.
        // Only once: a second failure points at the sources or toolchain, not the cache.
        let mut attempt = 0;
        loop {
            attempt += 1;
            match configure_and_build_soundtouch(
                &build_dir,
                st_src_path,
                requested_generator.as_deref(),
                &rc_shim_dir,
                is_windows,
                is_apple,
                apple_arch.as_deref(),
            ) {
                Ok(()) => break,
                Err(message) => {
                    if attempt >= 2 {
                        panic!("{message}");
                    }
                    println!(
                        "cargo:warning=[soundtouch] {message}; wiping {} and retrying once",
                        build_dir.display()
                    );
                    remove_tree(&build_dir);
                }
            }
        }
        println!("cargo:warning=[soundtouch] cmake build succeeded");
    }

    // Step 3: Find the built SoundTouchDLL shared library
    let lib_name = "SoundTouchDLL";
    let lib_filename = if is_windows {
        format!("{}.dll", lib_name)
    } else if is_apple {
        format!("lib{}.dylib", lib_name)
    } else {
        format!("lib{}.so", lib_name)
    };

    let lib_src = find_file(&build_dir, &lib_filename).unwrap_or_else(|| {
        panic!(
            "[soundtouch] Could not find {} in build directory {}",
            lib_filename,
            build_dir.display()
        )
    });
    println!(
        "cargo:warning=[soundtouch] found shared lib: {}",
        lib_src.display()
    );

    // Force a stable, relocatable Mach-O install name.
    if is_apple {
        let install_name = format!("@rpath/{}", lib_filename);
        let status = Command::new("install_name_tool")
            .arg("-id")
            .arg(&install_name)
            .arg(&lib_src)
            .status()
            .expect("[soundtouch] failed to run install_name_tool");
        if !status.success() {
            panic!(
                "[soundtouch] install_name_tool failed to set {} on {}",
                install_name,
                lib_src.display()
            );
        }
    }

    // Step 4: Link against the shared library
    let lib_search = lib_src.parent().unwrap();
    println!("cargo:rustc-link-search=native={}", lib_search.display());
    println!("cargo:rustc-link-lib=dylib={}", lib_name);

    if is_apple {
        println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path/../Frameworks");
        println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path/../Resources");
        println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path/../Resources/macos");
        println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path");
    } else if !is_windows {
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN");
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN/../lib/HiFiShifter");
    }

    // Step 5: Copy shared library to the target dir (for runtime linking) AND to
    // the source tree (for Tauri resource bundling / tauri_build validation).
    let target_dir = Path::new(&out_dir)
        .ancestors()
        .nth(3)
        .expect("[soundtouch] unexpected OUT_DIR depth");
    let lib_dst_target = target_dir.join(&lib_filename);

    if let Err(e) = std::fs::copy(&lib_src, &lib_dst_target) {
        println!(
            "cargo:warning=[soundtouch] could not copy {} to {}: {}",
            lib_src.display(),
            lib_dst_target.display(),
            e
        );
    }

    // Test executables live in target/<profile>/deps/.
    let deps_dir = target_dir.join("deps");
    let _ = std::fs::create_dir_all(&deps_dir);
    let lib_dst_deps = deps_dir.join(&lib_filename);
    if lib_dst_deps != lib_dst_target {
        let _ = std::fs::copy(&lib_src, &lib_dst_deps);
    }

    // Also copy to source tree path for tauri_build resource validation.
    // IMPORTANT: only write if bytes differ - writing unconditionally updates the
    // file timestamp every build, which triggers Tauri's dev watcher and causes
    // an infinite rebuild loop.
    let lib_dst_resource = st_src_path.join(&lib_filename);
    let src_bytes = std::fs::read(&lib_src).unwrap_or_default();
    let dst_bytes = std::fs::read(&lib_dst_resource).unwrap_or_default();
    if src_bytes != dst_bytes {
        // Write a temp file then rename: another target directory's build may read this tree
        // at the same time (a plain `fs::write` truncates first and a reader would see half a
        // DLL). A same-directory rename is atomic.
        let temp =
            lib_dst_resource.with_file_name(format!("{}.{}.tmp", lib_filename, std::process::id()));
        let written = std::fs::write(&temp, &src_bytes)
            .and_then(|()| std::fs::rename(&temp, &lib_dst_resource));
        if let Err(e) = written {
            let _ = std::fs::remove_file(&temp);
            println!(
                "cargo:warning=[soundtouch] could not write {}: {}",
                lib_dst_resource.display(),
                e
            );
        }
    }

    // The write-back is handed to dependent build scripts as metadata (DEP_SOUNDTOUCH_*); the
    // `links` key makes this script finish before theirs, so the mac packaging resource check
    // no longer races with it.
    println!("cargo:soundtouch_dll={}", lib_dst_resource.display());
}

/// Whether the shared SoundTouch build tree is up to date, by three cheap stats: (1)
/// `CMakeCache.txt` exists and records the requested generator; (2) the target library is in
/// the tree; (3) its mtime is not older than **every** input (`source/`, `include/`,
/// `CMakeLists.txt`). When unsure it returns false: an extra cmake run is only slow, a skipped
/// one would use a stale library.
fn soundtouch_is_fresh(
    build_dir: &Path,
    src: &Path,
    generator: Option<&str>,
    is_windows: bool,
    is_apple: bool,
    apple_arch: Option<&str>,
) -> bool {
    let Ok(text) = std::fs::read_to_string(build_dir.join("CMakeCache.txt")) else {
        return false;
    };
    if let Some(wanted) = generator {
        let recorded = text
            .lines()
            .find_map(|line| line.strip_prefix("CMAKE_GENERATOR:INTERNAL="));
        if recorded.is_some_and(|value| value != wanted) {
            return false;
        }
    }
    // The architecture is part of freshness: a cache without this entry was configured before
    // the architecture was passed to cmake and holds host-architecture output, so reconfigure.
    if let Some(wanted) = apple_arch {
        let recorded = text
            .lines()
            .find_map(|line| line.strip_prefix("CMAKE_OSX_ARCHITECTURES:"))
            .and_then(|rest| rest.split_once('=').map(|(_kind, value)| value));
        if recorded != Some(wanted) {
            return false;
        }
    }
    let lib_filename = if is_windows {
        "SoundTouchDLL.dll"
    } else if is_apple {
        "libSoundTouchDLL.dylib"
    } else {
        "libSoundTouchDLL.so"
    };
    let Some(lib) = find_file(build_dir, lib_filename) else {
        return false;
    };
    let Ok(lib_time) = std::fs::metadata(&lib).and_then(|meta| meta.modified()) else {
        return false;
    };
    // Compare only real inputs (the same set as `rerun-if-changed`): the `SoundTouchDLL.dll`
    // written back to the tree root is a product and would make the check always false.
    let inputs = [
        src.join("source"),
        src.join("include"),
        src.join("CMakeLists.txt"),
    ];
    let Some(newest_input) = newest_mtime(&inputs) else {
        return false;
    };
    lib_time >= newest_input
}

/// The newest mtime among a set of paths (directories recurse); None when no timestamp is
/// readable.
fn newest_mtime(roots: &[PathBuf]) -> Option<SystemTime> {
    let mut newest: Option<SystemTime> = None;
    let mut stack: Vec<PathBuf> = Vec::new();
    for root in roots {
        if let Ok(modified) = std::fs::metadata(root).and_then(|meta| meta.modified()) {
            newest = Some(newest.map_or(modified, |current| current.max(modified)));
        }
        stack.push(root.clone());
    }
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                stack.push(entry.path());
            }
            if let Ok(modified) = entry.metadata().and_then(|meta| meta.modified()) {
                newest = Some(newest.map_or(modified, |current| current.max(modified)));
            }
        }
    }
    newest
}

fn has_entries(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .map(|mut entries| entries.next().is_some())
        .unwrap_or(false)
}

/// Removes a build tree (a missing tree counts as success). It does not `expect`: it only runs
/// when the tree is known broken, and a failed delete must not end the build with an unrelated
/// panic; the following cmake reports its own error.
fn remove_tree(dir: &Path) {
    if let Err(error) = std::fs::remove_dir_all(dir) {
        if error.kind() != std::io::ErrorKind::NotFound {
            println!(
                "cargo:warning=[soundtouch] could not remove {}: {error}",
                dir.display()
            );
        }
    }
    let _ = std::fs::create_dir_all(dir);
}

/// Configures and builds SoundTouchDLL; returns a readable reason instead of panicking, so the
/// caller can wipe and retry (see [`build_soundtouch`]).
///
/// The executable a CMake generator really depends on (`NMake Makefiles` -> `nmake`, `Ninja`
/// -> `ninja`): the generator is pinned by the environment layer
/// (`scripts/env/native-toolchain.ps1`), which only works in a process that imported the MSVC
/// environment, and a missing import otherwise yields unrelated cmake errors.
fn generator_driver(generator: &str) -> Option<&'static str> {
    match generator {
        "NMake Makefiles" => Some("nmake"),
        "Ninja" => Some("ninja"),
        _ => None,
    }
}

fn command_on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    let mut names = vec![name.to_string()];
    if cfg!(windows) {
        names.push(format!("{name}.exe"));
    }
    for dir in std::env::split_paths(&path) {
        for candidate in &names {
            let full = dir.join(candidate);
            if full.is_file() {
                return true;
            }
        }
    }
    false
}
#[allow(clippy::too_many_arguments)]
fn configure_and_build_soundtouch(
    build_dir: &Path,
    st_src_path: &Path,
    requested_generator: Option<&str>,
    rc_shim_dir: &Path,
    is_windows: bool,
    is_apple: bool,
    apple_arch: Option<&str>,
) -> Result<(), String> {
    // Fail fast with a plain message: when the executable the pinned generator needs is not on
    // PATH, name the next step instead of letting cmake print two unrelated errors.
    if let Some(generator) = requested_generator {
        if let Some(driver) = generator_driver(generator) {
            if !command_on_path(driver) {
                panic!(
                    "[soundtouch] CMake generator `{}` needs `{}` on PATH, but it is not there.\n\
                     On Windows the MSVC environment must be imported into the SAME process first:\n    \
                     . .\\scripts\\env\\msvc-env.ps1          # local / build.ps1\n    \
                     scripts\\setup\\export-msvc-env.ps1     # CI (writes $GITHUB_ENV)\n\
                     TARGET={}",
                    generator,
                    driver,
                    std::env::var("TARGET").unwrap_or_default()
                );
            }
        }
    }

    // Step 1: CMake configure - build SoundTouchDLL as a shared library.
    let mut cfg = Command::new("cmake");
    cfg.arg("-S").arg(st_src_path);
    cfg.arg("-B").arg(build_dir);
    cfg.arg("-DCMAKE_POLICY_VERSION_MINIMUM=3.5");
    // Upstream's cmake_minimum_required(VERSION 3.1) warns on modern CMake; the upstream tree
    // must stay pristine (see verify_soundtouch_checkout), so silence it from the caller.
    cfg.arg("-Wno-deprecated");
    cfg.arg("-DCMAKE_BUILD_TYPE=Release");
    cfg.arg("-DSOUNDTOUCH_DLL=ON");
    // Do not build soundstretch: upstream's `SOUNDSTRETCH` defaults ON and builds a console
    // program we never load (only `SoundTouchDLL` is loaded, see soundtouch.rs); keeping it out
    // of the build graph also removes the `U1073 ... soundstretch.dir\build.make` failure path.
    cfg.arg("-DSOUNDSTRETCH=OFF");
    if let Some(generator) = requested_generator {
        cfg.arg("-G").arg(generator);
        println!(
            "cargo:warning=[soundtouch] using pinned CMAKE_GENERATOR={}",
            generator
        );
    }
    if is_windows {
        // The quotes are for rc.exe: OUT_DIR may lie under a path with spaces.
        cfg.arg(format!(
            "-DCMAKE_RC_FLAGS:STRING=/I\"{}\"",
            rc_shim_dir.display()
        ));
    }

    if is_apple {
        cfg.arg("-DCMAKE_INSTALL_NAME_DIR=@rpath");
        cfg.arg("-DCMAKE_MACOSX_RPATH=ON");
        // See `cmake_apple_arch`: without it cmake builds for the host architecture.
        if let Some(arch) = apple_arch {
            cfg.arg(format!("-DCMAKE_OSX_ARCHITECTURES={arch}"));
        }
    }

    println!("cargo:warning=[soundtouch] spawning cmake configure...");
    let output = cfg
        .output()
        .map_err(|error| format!("[soundtouch] failed to run cmake configure: {error}"))?;
    if !output.status.success() {
        println!(
            "cargo:warning=[soundtouch] cmake configure stderr:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        println!(
            "cargo:warning=[soundtouch] cmake configure stdout:\n{}",
            String::from_utf8_lossy(&output.stdout)
        );
        return Err(format!(
            "[soundtouch] CMake configure failed with exit code {:?}",
            output.status.code()
        ));
    }
    println!("cargo:warning=[soundtouch] cmake configure succeeded");

    // Step 2: CMake build - only the DLL target we actually load.
    let mut bld = Command::new("cmake");
    bld.arg("--build").arg(build_dir);
    bld.arg("--target").arg("SoundTouchDLL");
    bld.arg("--config").arg("Release");

    println!("cargo:warning=[soundtouch] spawning cmake build...");
    let output = bld
        .output()
        .map_err(|error| format!("[soundtouch] failed to run cmake build: {error}"))?;
    if !output.status.success() {
        println!(
            "cargo:warning=[soundtouch] cmake build stderr:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        println!(
            "cargo:warning=[soundtouch] cmake build stdout:\n{}",
            String::from_utf8_lossy(&output.stdout)
        );
        return Err(format!(
            "[soundtouch] CMake build failed with exit code {:?}",
            output.status.code()
        ));
    }
    Ok(())
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }

    let mut dirs_to_visit = vec![dir.to_path_buf()];

    while let Some(current) = dirs_to_visit.pop() {
        let entries = match std::fs::read_dir(&current) {
            Ok(e) => e,
            Err(_) => continue,
        };

        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs_to_visit.push(path);
            } else if path.is_file() {
                if let Some(fname) = path.file_name().and_then(|n| n.to_str()) {
                    if fname == name {
                        return Some(path);
                    }
                }
            }
        }
    }

    None
}
