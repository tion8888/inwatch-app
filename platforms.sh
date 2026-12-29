#!/bin/sh
# Compiles the core for iOS and Android. Windows is compiled and tested by GitHub Actions.
set -e
cd "$(dirname "$0")"
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
rustup target add aarch64-apple-ios aarch64-linux-android
sdk="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
export ANDROID_NDK_ROOT="${ANDROID_NDK_ROOT:-$(ls -d "$sdk"/ndk/* | tail -1)}"
bin="$ANDROID_NDK_ROOT/toolchains/llvm/prebuilt/darwin-x86_64/bin"
export CC_aarch64_linux_android="$bin/aarch64-linux-android26-clang" CXX_aarch64_linux_android="$bin/aarch64-linux-android26-clang++"
export AR_aarch64_linux_android="$bin/llvm-ar" RANLIB_aarch64_linux_android="$bin/llvm-ranlib"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CC_aarch64_linux_android"
PATH="$bin:$PATH" cargo build -p inwatch-core --target aarch64-apple-ios --target aarch64-linux-android
