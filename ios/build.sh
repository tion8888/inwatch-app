#!/bin/sh
# Builds InWatch for iPhone. Needs Rust with the targets aarch64-apple-ios and aarch64-apple-ios-sim, Xcode 26 or newer, and uv.
#   build.sh               the app for the simulator, in ios/build/Build/Products/Debug-iphonesimulator
#   build.sh core [device] only the Rust part and what Xcode needs from it. Run it before opening the project.
#   build.sh device        the app for a phone. Set INWATCH_TEAM to the ID of a development team to sign it.
set -e
cd "$(dirname "$0")"
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
# As in the project. Without it, parts written in C are built for the newest version, and do not link.
export IPHONEOS_DEPLOYMENT_TARGET=26.0

if [ "$1" = device ] || [ "$2" = device ]; then kind=device target=aarch64-apple-ios; else kind=simulator target=aarch64-apple-ios-sim; fi
(cd .. && cargo rustc -q --release -p inwatch-bridge --lib --crate-type staticlib --target $target)
# The description of the bridge comes from a library for this Mac, which must not be built for a phone.
made=$(mktemp -d)
(cd .. && unset IPHONEOS_DEPLOYMENT_TARGET && cargo build -q --release -p inwatch-bridge --lib &&
    cargo run -q --release -p inwatch-bridge --bin uniffi-bindgen -- \
        generate --library target/release/libinwatch_bridge.dylib --language swift --out-dir "$made")
mkdir -p Generated/FFI Generated/Bridge Generated/Library/$kind
# Only what changed, so that a second build is quick.
put() { cmp -s "$1" "$2" || cp "$1" "$2"; }
put "$made/inwatch_bridgeFFI.h" Generated/FFI/inwatch_bridgeFFI.h
put "$made/inwatch_bridgeFFI.modulemap" Generated/FFI/module.modulemap
put "$made/inwatch_bridge.swift" Generated/Bridge/inwatch_bridge.swift
rm -r "$made"
ln -sf ../../../../target/$target/release/libinwatch_bridge.a Generated/Library/$kind/libinwatch_bridge.a

# What identifies InWatch to Google and Microsoft. It is never part of the source, as in mac/build.sh. An iPhone app
# has a client ID of its own at Google, of the type "iOS" and without a secret.
from="${INWATCH_REGISTRATIONS:-$HOME/.config/inwatch}" to=Generated/Registrations
rm -rf $to && mkdir -p $to
if [ -f "$from/google-ios.txt" ]; then
    tr -d '[:space:]' < "$from/google-ios.txt" | grep -qxE '[0-9A-Za-z-]+\.apps\.googleusercontent\.com' ||
        { echo "$from/google-ios.txt is not a client ID from Google Cloud" >&2; exit 1; }
    tr -d '[:space:]' < "$from/google-ios.txt" > $to/google
fi
if [ -f "$from/microsoft.txt" ]; then
    tr -d '[:space:]' < "$from/microsoft.txt" | grep -qxE '[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}' ||
        { echo "$from/microsoft.txt is not an \"Application (client) ID\" from Microsoft Entra" >&2; exit 1; }
    tr -d '[:space:]' < "$from/microsoft.txt" > $to/microsoft
fi
# The engine of the natural voice. Only the first time, and then it takes a few minutes.
../apple/KokoroLite/onnxruntime/build.sh
[ "$1" != core ] || exit 0

if [ $kind = device ]; then
    if [ -n "$INWATCH_TEAM" ]; then set -- DEVELOPMENT_TEAM="$INWATCH_TEAM"; else set -- CODE_SIGNING_ALLOWED=NO; fi
    xcodebuild -quiet -project InWatch.xcodeproj -scheme InWatch -configuration Release -destination generic/platform=iOS -derivedDataPath build "$@" build
else
    xcodebuild -quiet -project InWatch.xcodeproj -scheme InWatch -destination "generic/platform=iOS Simulator" -derivedDataPath build ARCHS=arm64 build
fi
