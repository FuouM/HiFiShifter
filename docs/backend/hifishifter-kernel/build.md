# build.rs

Source: `backend/hifishifter-kernel/build.rs`

Native dependency build of the kernel: WORLD (C++ static), Signalsmith Stretch (static, with a
C wrapper), SoundTouchDLL (CMake, a link-time dependency) and vslib (closed Windows DLL), plus
the injection of the build identity.

## Why the kernel needs a build.rs

Native FFI is declared directly in kernel modules: `time_stretch` -> `sstretch` (Signalsmith
Stretch, **statically linked**) and `time_stretch` -> `soundtouch` (`#[link(name =
"SoundTouchDLL")]`, a **link-time dependency**).

These builds used to live in `backend/src-tauri/build.rs`. While the kernel was only a module
of the app that was enough: the link arguments came from the app's build script and the final
binary still linked.

**But the plugin (`hifishifter-plugin`) is another build target**: when it links the kernel on
its own, the app's build script does not take part at all. The symbols then resolve nowhere
and become **link errors**, and the symptom shows only in plugin builds; after `git mv`,
running tests inside the app is **completely fine**. This is the "looks successful, explodes in
the DAW" class of trap, so build ownership must move together with the module.

Design basis: `docs/superpowers/specs/2026-10-04-ara-plugin-v1-design.md` section 4.9.

## Why `third_party/` did not move too

`tauri.conf.json` references it by relative path in three configs for resource packaging.
Moving it out of `src-tauri/` would make Tauri's resource paths point outside the crate: more
risk than benefit. So build.rs references it by relative path (`THIRD_PARTY`) and documents the
coupling.

## Why the build identity is injected here

`build_info` lives in the **kernel**, and `rustc-env` is injected **per crate**. Previously only
the app and plugin build scripts called `git_info::emit`, not the kernel's, so the four
variables were **all undefined** in the compilation unit `build_info` reads them in; the
commit was empty in the About dialogs, log session headers and diagnostic bundles of both the
app and the plugin (while the key-name test stayed green). Injection must happen in the crate
**where the reader lives**; that is the semantics of `option_env!`, not a convention that can
be bypassed.

## `native_build_root`

Why not `OUT_DIR`: its directory name comes from cargo's **unit fingerprint**; `cargo check`,
`cargo test`, `cargo clippy`, `-p crate` and `--workspace` each get one, so the same C++ is
compiled in full many times. 19 copies of `target/debug/build/hifishifter-kernel-*` (7.8 to 9.6
MB each, about 170 MB in total) were measured on one machine with identical sources, compiler
and flags.

With a fixed path at the target root, "switching the cargo subcommand" no longer recompiles
C++: `cc` products are judged fresh there by mtime and the cmake tree by cache + input mtime.
Sharing one product between the two profiles is safe because these libraries are always built
with `/O2` / `-O2`, independent of the cargo profile.

Why the target root is derived from `OUT_DIR`: `OUT_DIR = <target>/<profile>/build/<pkg>-<hash>/out`
and four levels up is `<target>`; this also holds when `CARGO_TARGET_DIR` points elsewhere.

## `target_os`

A build script is compiled for the **host**, so `cfg!(target_os = ...)` in it answers "which
machine am I building on", not "for whom". They differ when cross-compiling: building an
Android package on Windows makes `cfg!(target_os = "windows")` true, so `-fPIC` would be
**skipped** although an Android .so needs position-independent code, and the symptom is a
string of link errors unrelated to PIC. The only correct source is cargo's
`CARGO_CFG_TARGET_OS`.

## `cmake_apple_arch`

Why we must pass it ourselves: this module spawns `cmake` directly, **without the `cmake`
crate**, which would add `-DCMAKE_OSX_ARCHITECTURES` automatically when cross-compiling; on
this code path it does not exist. Without the value, cmake always produces the **host**
architecture: cross-compiling x86_64 on Apple Silicon still yields an arm64 dylib while the
Rust side looks fine, and a single-architecture dependency slips into the universal package,
visible only with `lipo -archs` (that is how `Assert universal Mach-O` of CI run
46099076516 went red).

## `is_mobile_target`

Two native dependencies are **desktop-only**: SoundTouchDLL is a CMake-built desktop dynamic
library (Android/iOS have neither a CMake toolchain nor a packaging location for `.so` /
`.dylib`), and vslib is a closed Windows DLL. Mobile keeps only WORLD (C++ static) and
Signalsmith (header-only), both buildable with the NDK clang. Without this gate a mobile
target would get stuck in the build script with an error pointing at cmake.

## `main`

The build identity must run **before** any early return. `HIFISHIFTER_SKIP_NATIVE_BUILD=1`
only skips the **native libraries**; the identity is a pure `git` query (milliseconds). Put
after the early return, CI type-check builds would get a `build_info` "without a commit", a
difference that appears only in CI, the "fine locally, explodes in CI" class of trap this
repository has hit repeatedly. This is the only injection point: the app and plugin shells do
not call `git_info::emit`; they read the same identity through this crate's `build_info`.

The watch set is only `src`: the kernel's only binary input is its own source. The dirty flag
answers "which commit does this binary correspond to"; watching unrelated directories would
make it "always dirty", which is no signal.

Why `rerun-if-env-changed` is required: cargo only re-runs the build script when sources change
by default. Without these lines, the most common local flow "type-check once under
`HIFISHIFTER_SKIP_NATIVE_BUILD=1`, then build normally" would **reuse the artifact without
native libraries** and fail at link time with missing sstretch / world symbols, while the real
cause is that the build script did not re-run.

## `build_world_static`

Moved unchanged from `backend/src-tauri/build.rs`, only the `third_party` root path changed.

Why it follows the kernel: `world_vocoder` / `streaming_world` / `renderer::world` are now in
the kernel and call WORLD's C++ symbols (`CheapTrick` / `D4C` / `Synthesis` and so on). These
symbols come from the static library built here; left in the app's build.rs, the kernel's
**test binary** and the plugin would report `LNK2019: unresolved external symbol` (measured).

## `build_vslib`

Why it follows the kernel: `vslib.rs` is now in the kernel (`renderer/vslib_processor.rs` needs
it) and `#[link(name = "vslib_x64")]` is a **link-time** dependency, like SoundTouch: left in
the app's build.rs, linking the kernel on its own from the plugin reports `LNK1181: cannot
open input file 'vslib_x64.lib'` (measured).

## `build_soundtouch`

Moved unchanged from `backend/src-tauri/build.rs`, only the `third_party` root path changed.

One intentional "out of bounds" write remains: Step 5 writes the built DLL back into the
source tree `third_party/soundtouch-static/soundtouch/`. That is **for Tauri resource
packaging** (`tauri.conf.json` packs it by that relative path), not for the kernel. After the
move this script keeps writing it, so behaviour is as before.

The three early returns, in order: (1) a mobile target has no packaging location and no CMake
toolchain for the desktop dynamic library, and keeps only WORLD + Signalsmith; (2) the
`soundtouch` feature is an **optional runtime dependency** (the module loads it with libloading
by absolute path, see the module header of soundtouch.rs), so when it is off cmake must not
run; this used to execute unconditionally, so "a build without SoundTouch" still cloned the
upstream sources over the network; (3) the skip switch is handled by `main()`.

Watch only the real inputs, not the tree we write into. The tree is **still written** once
during the build: Step 5 writes the built `SoundTouchDLL.dll` back to the tree root (for the
`tauri_build` resource check), and `.git/` is in it as well (the pin check and the
"unmodified" check read it). **The sources themselves are not changed by a single byte**: the
MFC header missing from the resource script is supplied by `soundtouch_rc_shim`. Earlier the
whole tree was watched, so every cargo run decided "the source changed" and re-ran cmake
configure + build (about 1.5 to 2 s each time), and a changed product also recompiled the
kernel and relinked the 90 MB plugin test binary (about 16 s each). Now only the real inputs
(C++ sources and headers) are listed and the loop disappears structurally.

The generator must be pinned explicitly: once CMake has generated a `CMakeCache.txt` it only
reuses `CMAKE_GENERATOR:INTERNAL` from the cache, and later changes of the `CMAKE_GENERATOR`
environment variable have no effect. 8 old caches on the local machine were found written with
Visual Studio 17 2022 while `msvc-env.ps1` provides NMake Makefiles; an old cache made the
clippy gate die inside the build script and looked like broken sources. Hence: declare the
environment variable to trigger reruns, hand the generator explicitly to `-G`, and clean and
rebuild when the cache disagrees.

With no environment variable on Windows a definite answer is pinned: the shared build
directory is **reused across processes**, and "no pinned generator" means cmake picks by PATH;
vcvars puts Visual Studio's own Ninja on PATH, so on one machine process A records Ninja and
process B records NMake, and the shared directory is wiped and rebuilt every time (18 C++ files
recompiled once, measured). nmake ships with MSVC and is always available, so it is the answer
when nobody says anything; other platforms keep the cmake default (Unix Makefiles / Xcode)
because they have no such ambiguity.

Why not `OUT_DIR` any more: `cargo check` / `test` / `clippy` each have an `OUT_DIR`, so the
cmake tree was rebuilt in full 19 times. In the shared location under the target root it is
rebuilt only when sources/flags/generator really change. The directory name carries the
generator, otherwise an environment change (Ninja <-> NMake) would wipe the whole tree; with it,
both answers keep their own copy and switching is just a different directory.

The include shim for the resource script is generated only on Windows (only Windows compiles
.rc). Its content must be byte-stable: build.rs runs on every compile, and equal content is not
rewritten, so rc.exe's dependency timestamp is not refreshed for nothing (which would trigger
a resource recompile).

A non-empty directory without `CMakeCache.txt` is not a usable CMake tree. Observed on site
(2026-11-26 20:07, plugin stage of build.ps1):

    NMAKE : fatal error U1073: don't know how to make 'CMakeFiles\soundstretch.dir\build.make'

The directory held the `Makefile` / `Makefile2` of a previous configure while
`CMakeFiles/*/build.make` and `CMakeCache.txt` were gone: the remains of an **interrupted or
partly deleted** configure (`Clear-StaleCmakeCaches` deletes only half when a file is in use,
which leaves this shape). cmake sees the `Makefile` and does not generate again, while nmake
looks for the missing `build.make` via `Makefile2`, so **this machine can never build again**,
and the error message does not say a word about "a broken cache". The only criterion: a
directory without a cache must not be reused; a directory with a cache is kept consistent by
cmake itself.

No need to ask cmake when already up to date: the build script re-runs on **every `git commit`
and every change of `src/`**, and this is the only subprocess work in it. Three stats answer
"does it need to run", taking those unavoidable reruns from 0.5-1.5 s to 0.1 ms.

Why retry once: the criterion above stops "leftover directories" but not "the configure itself
was interrupted midway". Wiping and starting over turns any such leftover into a successful
build, the discipline already used elsewhere in this repository (the "stale cache self-heal" of
`Clear-StaleCmakeCaches`). Only one retry: a second failure means the problem is in the sources
or the toolchain, not the cache.

## `SOUNDTOUCH_PIN_JSON`

SoundTouch supply-chain pin: the `soundtouch` section of `scripts/env/plugin-sdks.json` is the
single source of truth (the same manifest as the ARA/VST3 SDK pins).

Why verification is mandatory: the clone uses `--branch 2.3.3`, and a tag is a **mutable
reference**: an upstream retag or a codeberg supply-chain incident would enter the audio
timebase code directly, and two builds could differ. After the clone (or reuse of an existing
checkout) HEAD is verified against the pin and any mismatch fails. A pin upgrade goes through
the review diff of `plugin-sdks.json`.

build.rs no longer modifies any upstream file: it used to patch `SoundTouchDLL.rc` and
`CMakeLists.txt` in place; the patches are all gone (the MFC header of the rc is replaced by an
include shim, the CMake policy by `-DCMAKE_POLICY_VERSION_MINIMUM`), so the checkout can be
byte-identical to upstream. That is also the precondition of "the distribution carries only the
LGPL text and no change notice".

## `verify_soundtouch_checkout`

Why "unmodified" is checked too: the shipped `SoundTouchDLL` claims to be an "unmodified
upstream library", so the package carries only the LGPL text and no change notice. That claim
can only be held by a build-time assertion: an old build.rs modified `SoundTouchDLL.rc` and
`CMakeLists.txt` in place, and a build environment that kept an old checkout would keep
building the DLL from the modified sources, the product contradicting the claim with the symptom
being only "a page is missing in the license". Only tracked sources are checked
(`--untracked-files=no` + a path filter): the DLL written back by Step 5 is a product, not a
change. A checkout without `.git` (offline mirror import) cannot be checked on either point:
skipped with one warning.

## `sdk_mirror_root`

Why it is implemented again in Rust: the single source of truth of the mirror root is
`scripts/env/sdk-env.ps1` (`Get-SdkMirrorRoot`), but build.rs cannot dot-source PowerShell. The
two defaults must be equal: the mirror holds one copy of the SoundTouch source
(`<mirror>/soundtouch`) that is used directly when offline, without touching the network.

## `RC_SHIM_AFXRES_H`

Stand-in for `afxres.h` for the resource compiler (a build-time include shim). The first section
of upstream `source/SoundTouchDLL/SoundTouchDLL.rc` does `#include "afxres.h"`, an MFC header
that fails to compile where MFC is not installed. The old approach **modified the upstream file
in place**, at the price of making the shipped SoundTouchDLL a "modified library": LGPL-2.1
section 2(b) requires every modified file to carry a change notice, so every distribution
package had to ship a SOUNDTOUCH-CHANGES.md.

Now only the **compiler's search path** changes: a header of the same name is generated in
OUT_DIR and put on rc.exe's include path with `CMAKE_RC_FLAGS=/I<dir>`. The upstream tree is
byte-identical to 2.3.3, so distribution needs only the LGPL text and no change disclosure.

Why not edit CMakeLists to add `include_directories`: that would again modify an upstream file;
`CMAKE_RC_FLAGS` is **caller** configuration and the source stays untouched. Why `-1`:
`IDC_STATIC` in `afxres.h` is `-1` (the empty ID of standard controls).

## `build_soundtouch` (DLL write-back)

Write the temp file first, then rename: this tree is **read at the same time by a build in
another target directory**: the app's build.rs and Tauri's resource check both open it, and
debug and release share one source tree (the two cargo processes do not exclude each other
because their target directories differ). `fs::write` truncates and then writes 57 KB, and a
build that reads the intermediate state gets half a DLL, a fault that only appears when "both
sides build at once" and whose error points somewhere else entirely. A rename in the same
directory is atomic: a reader sees either the old file or the new one.

The write-back is handed to dependent build scripts as metadata (`DEP_SOUNDTOUCH_*`); the
`links` key guarantees this script finishes before their build scripts, so the resource check
of mac packaging (`frameworks` in `tauri.conf.json`) no longer races with this write.

## `soundtouch_is_fresh`

Judged by three **cheap stats**: (1) `CMakeCache.txt` exists and its recorded generator equals
the request; (2) the target library is in the build tree; (3) its mtime is not earlier than
**every** input in the source tree (`source/`, `include/`, `CMakeLists.txt`). When all three
hold, configure + build would only confirm the same bytes again (0.5 to 1.5 s measured). When
unsure it always returns false: "one extra cmake run" is only slow, "one run too few" yields an
old library.

Why the architecture is part of "fresh": a cache without this entry was configured before the
architecture was passed to cmake and its product is the host architecture. It is judged stale
so it reconfigures once; otherwise everyone who already ran the old code locally would keep
getting the wrong dylib after the fix.

Compare only real inputs: the tree root also holds the `SoundTouchDLL.dll` written back by Step
5, a **product**; using it as an input would make the criterion always false (a freshly written
DLL is always newer than the one in the build tree) and cmake would re-run every time. So the
compared set equals `rerun-if-changed` exactly.

## `remove_tree`

Why no `expect`: the only call time is "the tree is known broken". A delete that fails (a file
in use by another process) must not end the build with a panic unrelated to this problem; let
the following cmake report its own error so whoever reads the log sees the real scene.

## `configure_and_build_soundtouch`

Why it returns a `Result` and does not panic: the caller wants "on failure wipe and retry once"
(see `build_soundtouch`); a panic here would turn a self-healing cache leftover into a machine
that can never build again.

## `generator_driver`

Why the build script needs to know the executable behind a generator: the generator is pinned by
the **environment layer** (see `scripts/env/native-toolchain.ps1`), which only takes effect in a
process that imported the MSVC environment. When an entry point does not import it (the
windows-arm64 CI leg of 2026-11-27 did not), cmake first reports `Running 'nmake' '-?' failed`,
then `CMAKE_CXX_COMPILER not set`, and finally this script panics: no line of the whole chain
mentions "the toolchain did not come in", and finding it took forty minutes of log reading.
So when the executable the generator needs is not on PATH, the executable next step is put
directly in the error message instead of letting cmake throw two unrelated errors.

## `configure_and_build_soundtouch` (CMake flags)

`-DCMAKE_POLICY_VERSION_MINIMUM=3.5` and `-Wno-deprecated`: upstream's
`cmake_minimum_required(VERSION 3.1)` warns about deprecation on modern CMake. The upstream
source must stay pristine (see `verify_soundtouch_checkout`), so this noise unrelated to the
build result is silenced from the caller.

Why soundstretch is not built: upstream `SOUNDSTRETCH` defaults to ON, builds three more CLI
source files and links a console program we never load. This repository only loads
`SoundTouchDLL` (see soundtouch.rs); the extra target is pure time, and the landing point of the
2026-11-26 `U1073: ... soundstretch.dir\build.make`; keeping it out of the build graph makes
that failure path not exist.
