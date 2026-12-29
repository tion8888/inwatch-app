#!/bin/sh
# Builds inwatch-cli and signs it, so that macOS sees every build as the same program and does not
# ask about the Keychain again. Prints the path of the result. Usage: scripts/build-cli.sh [folder]
set -eu
cd "$(dirname "$0")/.."
out=${1:-target/signed}
cargo build --release -p inwatch-cli >&2
identity=$(security find-identity -v -p codesigning | awk '/Apple Development/ { print $2; exit }')
if [ -z "$identity" ]; then
    echo "No Apple Development certificate found. Xcode can create one: Settings > Accounts." >&2
    exit 1
fi
mkdir -p "$out"
# A new file each time: changing a program in place would end a copy that is running.
new=$(mktemp "$out/.inwatch-cli.XXXXXX")
cp target/release/inwatch-cli "$new"
chmod 755 "$new"
codesign --force --sign "$identity" --identifier app.inwatch.cli "$new" >&2
mv "$new" "$out/inwatch-cli"
echo "$out/inwatch-cli"
