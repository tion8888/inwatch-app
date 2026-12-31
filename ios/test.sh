#!/bin/sh
# Taps through the app in the simulator, with invented mail from fake servers on this Mac. Touches no real account.
# Two can run at the same time with other INWATCH_PORTS and INWATCH_RESULTS, a folder.
# Usage: test.sh [name of a simulator, with ",OS=26.0" after it if that is not the newest] [more for xcodebuild, such as -only-testing:Tests/Taps/testReopen]
# The pictures it takes are put into ios/build/pictures, or into the folder of INWATCH_RESULTS.
set -e
cd "$(dirname "$0")"
phone="${1:-iPhone 18 Pro}"
# Of nine ports. Tests that run at the same time each need their own.
first="${INWATCH_PORTS:-48301}" out="${INWATCH_RESULTS:-build}"
[ $# = 0 ] || shift
# Old results are removed from this folder, so it has to be one that only holds results.
if [ -n "$INWATCH_RESULTS" ]; then
    case "$out" in /*) ;; *) out="./$out" ;; esac
    if [ -d "$out" ] && [ ! -e "$out/.inwatch-results" ] && [ -n "$(ls -A "$out")" ]; then
        echo "$out holds other files. Set INWATCH_RESULTS to a new or an empty folder." >&2; exit 1
    fi
    mkdir -p "$out" && touch "$out/.inwatch-results"
fi
./build.sh core
(cd .. && cargo build -q --release -p fake-gmail -p fake-calendar)
# Servers of another test would answer in place of these.
for port in $(seq $first $(($first + 8))); do
    if nc -z 127.0.0.1 $port 2>/dev/null; then echo "Port $port is in use, maybe by mac/check.sh. Try again when that is done." >&2; exit 1; fi
done
trap 'kill $servers 2>/dev/null' EXIT
bin=../target/release here=http://127.0.0.1
# Not the ports of mac/demo.sh, which may be running.
$bin/fake-gmail $first me@example.com 600 0 & servers=$!
$bin/fake-gmail $(($first + 1)) me@example.net 600 0 microsoft & servers="$servers $!"
$bin/fake-calendar google $(($first + 2)) & servers="$servers $!"
$bin/fake-calendar microsoft $(($first + 3)) & servers="$servers $!"
$bin/fake-gmail $(($first + 4)) me@example.org 600 0 imap & servers="$servers $!"
$bin/fake-calendar caldav $(($first + 6)) & servers="$servers $!"
# Only this one gets new mail, for the notifications.
$bin/fake-gmail $(($first + 7)) news@example.com 60 20 & servers="$servers $!"
# A large mailbox with Google's own limit.
PER_MINUTE=6000 $bin/fake-gmail $(($first + 8)) large@example.com 20000 20 & servers="$servers $!"
sleep 1
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
# xcodebuild passes these on to the tests without the first part of the name.
export TEST_RUNNER_INWATCH_DEMO="me@example.com=$here:$first microsoft:me@example.net=$here:$(($first + 1)) calendar:me@example.com=$here:$(($first + 2)) calendar:me@example.net=$here:$(($first + 3)) imap:me@example.org=imap://127.0.0.1:$(($first + 4))/$(($first + 5)) calendar:me@example.org=$here:$(($first + 6))"
export TEST_RUNNER_INWATCH_DEMO_NEWS="news@example.com=$here:$(($first + 7))"
export TEST_RUNNER_INWATCH_DEMO_LARGE="large@example.com=$here:$(($first + 8))"
# A folder for the natural voices. Without it, their test is skipped.
[ -z "$INWATCH_VOICES" ] || export TEST_RUNNER_INWATCH_VOICES="$INWATCH_VOICES"
rm -rf "$out/Taps.xcresult" "$out/pictures"
worked=0
# After a failure, Xcode would otherwise collect logs of the whole Mac for up to ten minutes.
xcodebuild -quiet -project InWatch.xcodeproj -scheme InWatch -destination "platform=iOS Simulator,name=$phone" -derivedDataPath "$out" \
    -resultBundlePath "$out/Taps.xcresult" -parallel-testing-enabled NO -collect-test-diagnostics never ARCHS=arm64 "$@" test || worked=$?
xcrun xcresulttool export attachments --path "$out/Taps.xcresult" --output-path "$out/pictures" >/dev/null || true
exit $worked
