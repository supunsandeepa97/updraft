#!/usr/bin/env bash
# Build Updraft with the Rust GNU toolchain (no Visual Studio). LLVM's
# dlltool (rustup component llvm-tools, copied to ~/.cargo/llvm-dlltool) is
# passed in RUSTFLAGS. Usage: ./build.sh [test|release|clippy|check]
set -euo pipefail
SC=$(ls -d ~/.rustup/toolchains/1.98.1-*/lib/rustlib/x86_64-pc-windows-gnu/bin/self-contained | head -1)
export PATH="$HOME/.cargo/bin:$SC:$PATH"
export RUSTFLAGS="-C dlltool=$(cygpath -m "$HOME")/.cargo/llvm-dlltool/llvm-dlltool.exe"
# Link with the toolchain's own rust-lld, not the bundled GNU ld. Several
# crates (windows, windows-core, schannel...) each ship a raw-dylib import
# library for kernel32.dll made by llvm-dlltool; GNU ld lays their thunks out
# wrongly, leaving imports unbound, and the exe crashes before main
# (STATUS_ACCESS_VIOLATION). rust-lld merges them correctly. Same toolchain,
# nothing installed. UPDRAFT_LINKER=gnu-ld goes back to the old linker.
if [ "${UPDRAFT_LINKER:-lld}" != "gnu-ld" ]; then
  RUSTFLAGS="$RUSTFLAGS -C linker-flavor=ld.lld -C linker=$(cygpath -m "$(dirname "$SC")")/rust-lld.exe"
fi
# Strip local folder names from the exe (panic/debug paths), so the
# release carries no user or folder names.
WS=$(cd "$(dirname "$0")/.." && pwd -W 2>/dev/null || pwd)
RUSTFLAGS="$RUSTFLAGS --remap-path-prefix=$(cygpath -w "$HOME")\\.cargo\\registry\\src=crates --remap-path-prefix=$(cygpath -w "$HOME")\\.rustup=rustup --remap-path-prefix=$(cygpath -w "$HOME")=home --remap-path-prefix=$(cygpath -w "$WS")=updraft"
export RUSTFLAGS
cd "$(dirname "$0")/.."
case "${1:-build}" in
  test) cargo test --locked -p updraft ;;
  clippy) cargo clippy --locked -p updraft --all-targets ;;
  check) cargo check --locked -p updraft --all-targets ;;
  release) cargo build --locked --release -p updraft && ls -l target/release/updraft.exe ;;
  *) cargo build --locked --release -p updraft ;;  # debug exe crashes before main (see DESIGN.md)
esac
