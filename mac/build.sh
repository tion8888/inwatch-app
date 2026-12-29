#!/bin/sh
# Builds InWatch.app into mac/build. Needs Rust and Xcode 26.6 or newer. `./build.sh test` runs the app's own tests.
# Set INWATCH_SIGN to the name of a signing identity. Without one, the first Apple Development identity is used.
set -e
cd "$(dirname "$0")"
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
# The oldest macOS the app opens on, also for the C code inside the Rust library. The same as in Package.swift and Info.plist.
export MACOSX_DEPLOYMENT_TARGET=26.0

(cd .. && cargo build -q --release -p inwatch-bridge --lib)
made=$(mktemp -d)
(cd .. && cargo run -q --release -p inwatch-bridge --bin uniffi-bindgen -- \
    generate --library target/release/libinwatch_bridge.dylib --language swift --out-dir "$made")
mkdir -p Generated/FFI Generated/Bridge
# Only what changed, so that a second build is quick.
put() { cmp -s "$1" "$2" || cp "$1" "$2"; }
put "$made/inwatch_bridgeFFI.h" Generated/FFI/inwatch_bridgeFFI.h
put "$made/inwatch_bridgeFFI.modulemap" Generated/FFI/module.modulemap
put "$made/inwatch_bridge.swift" Generated/Bridge/inwatch_bridge.swift
rm -r "$made"
# The linker prefers the .dylib, which the finished app would not find.
mkdir -p Generated/Library && ln -sf ../../../target/release/libinwatch_bridge.a Generated/Library/libinwatch_bridge.a

if [ "$1" = test ]; then exec xcrun swift test; fi
# Without the demo, mac/check.sh and mac/demo.sh cannot use the app. Check an ordinary build first.
if [ -n "$INWATCH_NO_DEMO" ]; then set -- -Xswiftc -DNO_DEMO --scratch-path .build/no-demo; else set --; fi
xcrun swift build -c release --product InWatch "$@"
made=.build && [ $# = 0 ] || made=.build/no-demo
# The new app is made to one side and then takes the old one's place. Writing into an app that is running makes
# macOS end it, with the message that it quit unexpectedly.
mkdir -p build && new=$(mktemp -d build/new.XXXXXX)
app=$new/InWatch.app
mkdir -p $app/Contents/MacOS $app/Contents/Resources
cp Support/Info.plist $app/Contents/Info.plist
cp Support/AppIcon.icns $app/Contents/Resources/AppIcon.icns
cp $made/release/InWatch $app/Contents/MacOS/InWatch
# The notices that must go with the work of others inside the app. FluidAudio's bundle for its LuxTTS voice in .build is
# left out on purpose: its data comes from a GPL program.
notices=../apple/KokoroLite/Sources/KokoroLite/Notices
mkdir $app/Contents/Resources/Licenses
cp ../LICENSE $app/Contents/Resources/Licenses/InWatch.txt
cp ../licenses/FluidAudio.txt "$notices/Kokoro.txt" "$notices/Rust libraries.txt" $app/Contents/Resources/Licenses/
# What identifies InWatch to Google and Microsoft, so that adding an account only asks for a sign-in. It is never
# part of the source: Google's terms forbid that for open source projects. Without it, the app asks for it once.
from="${INWATCH_REGISTRATIONS:-$HOME/.config/inwatch}" to=$app/Contents/Resources/Registrations
if [ -f "$from/google.json" ]; then
    plutil -extract installed.client_id raw -o /dev/null "$from/google.json" >/dev/null 2>&1 ||
        { echo "$from/google.json is not the file of a Google client of the type \"Desktop app\"" >&2; exit 1; }
    mkdir -p $to && cp "$from/google.json" $to/google
fi
if [ -f "$from/microsoft.txt" ]; then
    tr -d '[:space:]' < "$from/microsoft.txt" | grep -qxE '[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}' ||
        { echo "$from/microsoft.txt is not an \"Application (client) ID\" from Microsoft Entra" >&2; exit 1; }
    mkdir -p $to && tr -d '[:space:]' < "$from/microsoft.txt" > $to/microsoft
fi
sign="${INWATCH_SIGN:-$(security find-identity -v -p codesigning | sed -n 's/.*"\(Apple Development[^"]*\)".*/\1/p' | head -1)}"
# A fixed identity lets the Keychain recognize the next build. "-" signs without one.
codesign --force --options runtime --sign "${sign:--}" $app 2>/dev/null
rm -rf build/previous && mkdir build/previous
[ ! -d build/InWatch.app ] || mv build/InWatch.app build/previous/
mv $app build/InWatch.app && rmdir $new
echo "Built $(pwd)/build/InWatch.app"
