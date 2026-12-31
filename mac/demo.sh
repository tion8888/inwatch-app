#!/bin/sh
# Opens the app with made-up mail and calendars from fake servers, one account at Google, one at Microsoft
# and one at a service like iCloud.
# Touches no real account. Quit the app to end it. Usage: demo.sh [messages] [seconds between new messages]
set -e
cd "$(dirname "$0")/.."
for p in 48201 48202 48203 48204 48205 48206 48207; do
    if nc -z 127.0.0.1 $p 2>/dev/null; then echo "Port $p is in use. Is another demo running?" >&2; exit 1; fi
done
[ -d mac/build/InWatch.app ] || env -u INWATCH_NO_DEMO mac/build.sh
# The first name is only in an app that has a demo. One without the second is older, and would remove copies of attachments
# that belong to other programs.
for name in INWATCH_DEMO_EMPTY app.inwatch.mac.copies; do
    grep -qa $name mac/build/InWatch.app/Contents/MacOS/InWatch ||
        { echo "mac/build/InWatch.app is too old or was built without the demo. Run mac/build.sh first, without INWATCH_NO_DEMO." >&2; exit 1; }
done
cargo build -q --release -p fake-gmail -p fake-calendar
data=$(mktemp -d)
trap 'kill $servers 2>/dev/null; rm -r "$data"' EXIT
# Its own copy, so that a new build does not disturb it.
cp -R mac/build/InWatch.app "$data/InWatch.app"
bin=target/release here=http://127.0.0.1
$bin/fake-gmail 48201 me@example.com "${1:-600}" "${2:-30}" & servers=$!
$bin/fake-gmail 48202 me@example.net "${1:-600}" 0 microsoft & servers="$servers $!"
$bin/fake-calendar google 48203 & servers="$servers $!"
$bin/fake-calendar microsoft 48204 & servers="$servers $!"
$bin/fake-gmail 48205 me@example.org "${1:-600}" 0 imap & servers="$servers $!"
$bin/fake-calendar caldav 48207 & servers="$servers $!"
sleep 1
INWATCH_DEMO="me@example.com=$here:48201 microsoft:me@example.net=$here:48202 calendar:me@example.com=$here:48203 calendar:me@example.net=$here:48204 imap:me@example.org=imap://127.0.0.1:48205/48206 calendar:me@example.org=$here:48207" \
    INWATCH_DEMO_FOLDER="$data" "$data/InWatch.app/Contents/MacOS/InWatch" -ApplePersistenceIgnoreState YES
