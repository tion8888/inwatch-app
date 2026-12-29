#!/bin/sh
# Builds the Rust library, generates the Swift bindings and runs the scroll test.
# A small window opens for about 20 seconds and closes itself.
set -e
cd "$(dirname "$0")/.."
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
out=target/swift; mkdir -p $out
cargo build --release -p m0-bridge
cargo run -q --release -p m0-bridge --bin uniffi-bindgen -- generate --library target/release/libm0_bridge.dylib --language swift --out-dir $out
cp $out/m0_bridgeFFI.modulemap $out/module.modulemap
cp bridge/scroll.swift $out/main.swift
xcrun --sdk macosx swiftc -O -swift-version 6 -target arm64-apple-macos27.0 -I $out $out/main.swift $out/m0_bridge.swift target/release/libm0_bridge.a -framework Security -o $out/scroll
db="${TMPDIR:-/tmp}/inwatch-m0-scroll.db"; rm -f "$db"*
$out/scroll "$db" create
rm -f "$db"*
