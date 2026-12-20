#!/bin/sh
# Type-check crates for Windows from Linux: tools/wincheck.sh -p scc-eafchud [-p ...]
# ring (rustls) builds C code, so it needs clang-cl + llvm-lib and a few stub
# C headers (tools/winstub). Enough to type-check, not to link.
HERE=$(cd "$(dirname "$0")" && pwd)
export PATH=$HOME/.cargo/bin:$PATH
export CC_x86_64_pc_windows_msvc=clang-cl-18 AR_x86_64_pc_windows_msvc=llvm-lib-18
export CFLAGS_x86_64_pc_windows_msvc="/imsvc $HERE/winstub"
exec cargo check --target x86_64-pc-windows-msvc "$@"
