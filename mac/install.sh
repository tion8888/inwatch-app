#!/bin/sh
# Builds InWatch, checks it and puts it into ~/Applications, for use with real accounts. Later builds in mac/build do not
# touch that copy. Quit InWatch before installing a newer one.
set -e
cd "$(dirname "$0")"
to="$HOME/Applications/InWatch.app"
if pgrep -qf "^$to/Contents/MacOS/InWatch"; then echo "InWatch is running. Quit it first." >&2; exit 1; fi
./build.sh
# Opens it again and again with accounts of every kind and clicks through it, on made-up mail. About four minutes.
./check.sh
mkdir -p "$HOME/Applications"
new=$(mktemp -d "$HOME/Applications/.inwatch.XXXXXX")
cp -R build/InWatch.app "$new/InWatch.app"
codesign --verify --strict "$new/InWatch.app"
[ ! -d "$to" ] || mv "$to" "$new/previous.app"
mv "$new/InWatch.app" "$to"
rm -r "$new"
echo "Installed $to"
