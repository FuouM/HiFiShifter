#!/usr/bin/env bash
# Builds backend/hifishifter-dsp-wasm for wasm32-wasip1 (the kernel DSP for the TS backend).
#
# Output: backend/target/wasm32-wasip1/<profile>/hifishifter_dsp_wasm.wasm
#
# Toolchain (the kernel compiles C++: WORLD, Signalsmith Stretch):
# - WASI_SDK_PATH set: wasi-sdk's clang and sysroot (any OS).
# - Otherwise the distro packages, Ubuntu/Debian:
#     apt-get install clang lld libc++-18-dev-wasm32 libc++abi-18-dev-wasm32 \
#                     libclang-rt-18-dev-wasm32 wasi-libc
# - rustup target add wasm32-wasip1 (for the toolchain pinned in rust-toolchain.toml).
#
# Usage: scripts/wasm/build-dsp-wasm.sh [--debug | --prebuilt]
#
# --prebuilt also updates backend/hifishifter-dsp-wasm/prebuilt/, the committed copy for
# consumers without this toolchain. Run it after changing the module or the kernel DSP it
# uses, then smoke-test the copy.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
profile_flag="--release"
profile_dir="release"
case "${1:-}" in
"" | --debug | --prebuilt) ;;
*)
    echo "unknown option: $1" >&2
    exit 1
    ;;
esac
if [[ "${1:-}" == "--debug" ]]; then
    profile_flag=""
    profile_dir="debug"
fi

if [[ -n "${WASI_SDK_PATH:-}" ]]; then
    cc="$WASI_SDK_PATH/bin/clang"
    cxx="$WASI_SDK_PATH/bin/clang++"
    ar="$WASI_SDK_PATH/bin/llvm-ar"
    sysroot="$WASI_SDK_PATH/share/wasi-sysroot"
    cxx_lib_dir="$sysroot/lib/wasm32-wasip1"
    [[ -d "$cxx_lib_dir" ]] || cxx_lib_dir="$sysroot/lib/wasm32-wasi"
else
    cc="clang"
    cxx="clang++"
    ar="$(command -v llvm-ar || ls /usr/bin/llvm-ar-* 2>/dev/null | sort -V | tail -1)"
    sysroot="/usr"
    cxx_lib_dir="/usr/lib/wasm32-wasi"
fi

if [[ ! -f "$cxx_lib_dir/libc++.a" || ! -f "$cxx_lib_dir/libc++abi.a" ]]; then
    echo "[dsp-wasm] libc++ for WASI not found in $cxx_lib_dir (see the header of this script)" >&2
    exit 1
fi

# Link libc++ only, from a directory of its own: putting the distro's wasi libc on the
# search path would shadow Rust's self-contained one (undefined __wasi_init_tp).
link_dir="$repo_root/backend/target/wasm32-wasip1/cxx-link"
mkdir -p "$link_dir"
cp "$cxx_lib_dir/libc++.a" "$cxx_lib_dir/libc++abi.a" "$link_dir/"

export CC_wasm32_wasip1="$cc"
export CXX_wasm32_wasip1="$cxx"
export AR_wasm32_wasip1="$ar"
export CFLAGS_wasm32_wasip1="--target=wasm32-wasi --sysroot=$sysroot"
export CXXFLAGS_wasm32_wasip1="--target=wasm32-wasi --sysroot=$sysroot -fno-exceptions"
export CARGO_TARGET_WASM32_WASIP1_RUSTFLAGS="-L $link_dir -l static=c++ -l static=c++abi -C strip=symbols --remap-path-prefix=$repo_root=. --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo"

cd "$repo_root/backend"
# shellcheck disable=SC2086
cargo build -p hifishifter-dsp-wasm --target wasm32-wasip1 $profile_flag

out="$repo_root/backend/target/wasm32-wasip1/$profile_dir/hifishifter_dsp_wasm.wasm"
echo "[dsp-wasm] $out ($(wc -c < "$out") bytes)"

if [[ "${1:-}" == "--prebuilt" ]]; then
    prebuilt="$repo_root/backend/hifishifter-dsp-wasm/prebuilt"
    mkdir -p "$prebuilt"
    cp "$out" "$prebuilt/"
    echo "[dsp-wasm] copied to $prebuilt"
fi
