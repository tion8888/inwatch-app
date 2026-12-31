#!/bin/bash
# Uses the built app the way a person does, on made-up mail from fake servers. Touches no real account.
# It opens the app with a Google, a Microsoft and an IMAP account, closes it, opens it again on the same data several times,
# and then clicks and types through every screen. install.sh runs this first.
# The app stays behind other windows meanwhile, but its windows can be seen. Before macOS 27 it has to be in front. Usage: check.sh [app]
set -e
cd "$(dirname "$0")/.."
app=${1:-mac/build/InWatch.app}
[ -d "$app" ] || { echo "There is no $app. Run mac/build.sh first." >&2; exit 1; }
# A pass of an older build says nothing about the code that is here now.
newer=$([ $# != 0 ] || find mac/Sources mac/Support mac/Package.swift apple/ReadAloud/Sources crates Cargo.lock -type f -newer "$app/Contents/MacOS/InWatch" -not -path '*/tests/*' | head -1)
[ -z "$newer" ] || { echo "$app is older than $newer. Run mac/build.sh first." >&2; exit 1; }
# The first name is only in an app that has a demo. An older app without one would open the person's own mail. One without the
# second name is older too, and would remove copies of attachments that belong to other programs.
harmless() { grep -qa INWATCH_DEMO_EMPTY "$1/Contents/MacOS/InWatch" && grep -qa app.inwatch.mac.copies "$1/Contents/MacOS/InWatch"; }
harmless "$app" || { echo "$app is too old or was built without the demo. Run mac/build.sh first, without INWATCH_NO_DEMO." >&2; exit 1; }
for p in 48301 48302 48303 48304 48305 48306 48307; do
    if nc -z 127.0.0.1 $p 2>/dev/null; then echo "Port $p is in use. Is another check running?" >&2; exit 1; fi
done
cargo build -q --release -p fake-gmail -p fake-calendar
work=$(mktemp -d); data="$work/data"; mkdir "$data"
servers= running=
# macOS keeps window positions and the chosen settings page for everything with the same identifier. The copies get another one,
# to stay apart from the person's own InWatch and from another check.
id=app.inwatch.check.$$
trap 'kill $running $servers 2>/dev/null; wait 2>/dev/null; sleep 1; defaults delete $id >/dev/null 2>&1; rm -f "$HOME/Library/Preferences/$id.plist"; rm -r "$work"' EXIT
fail() { echo "FAILED: $1" >&2; tail -n 25 "$work/log" >&2 2>/dev/null; exit 1; }
# Their own copies, so that a new build or install does not disturb them.
copy() {
    cp -R "$1" "$work/$2.app"
    plutil -replace CFBundleIdentifier -string $id "$work/$2.app/Contents/Info.plist"
    codesign --force --options runtime --sign - "$work/$2.app" 2>/dev/null
}
copy "$app" new
if [ -d "$HOME/Applications/InWatch.app" ]; then
    if harmless "$HOME/Applications/InWatch.app"; then copy "$HOME/Applications/InWatch.app" installed
    else echo "The installed InWatch is too old or has no demo, so it is not opened, and mail made by it is not checked."; fi
fi

bin=target/release here=http://127.0.0.1
serve() { "$@" >"$work/servers.log" 2>&1 & servers="$servers $!"; }
serve $bin/fake-gmail 48301 me@example.com 600 0
serve $bin/fake-gmail 48302 me@example.net 600 0 microsoft
serve $bin/fake-calendar google 48303
serve $bin/fake-calendar microsoft 48304
serve $bin/fake-gmail 48305 me@example.org 600 0 imap
serve $bin/fake-calendar caldav 48307
sleep 1

open_app() {
    data="${INWATCH_FOLDER:-$work/data}"; mkdir -p "$data"
    rm -f "$data/do" "$data/done"; touch "$data/do"; asked=0
    INWATCH_DEMO="me@example.com=$here:48301 microsoft:me@example.net=$here:48302 calendar:me@example.com=$here:48303 calendar:me@example.net=$here:48304 imap:me@example.org=imap://127.0.0.1:48305/48306 calendar:me@example.org=$here:48307" \
        INWATCH_DEMO_FOLDER="$data" "$work/$1.app/Contents/MacOS/InWatch" -ApplePersistenceIgnoreState YES >"$work/log" 2>&1 & running=$!
    # Before macOS 27, clicks sent to the rows of a list count only in the app in front.
    [ "$(sw_vers -productVersion | cut -d. -f1)" -ge 27 ] || ask 30 front
}
# ask seconds command: gives the app a command and prints its answer.
ask() {
    asked=$((asked + 1)); echo "$2" >>"$data/do"
    for _ in $(seq $(($1 * 10))); do
        if [ "$(head -1 "$data/done" 2>/dev/null | cut -d' ' -f1)" = $asked ]; then answer=$(cut -d' ' -f2- "$data/done"); return; fi
        kill -0 $running 2>/dev/null || fail "InWatch ended by itself at \"$2\"."
        sleep 0.1
    done
    fail "InWatch did not answer \"$2\" within $1 seconds. It may be stuck."
}
# All three accounts are there, with all of their mail.
complete() {
    for _ in $(seq 60); do
        ask 30 accounts
        [ "$(echo "$answer" | grep -o 'content left 0' | wc -l | tr -d ' ')" = 3 ] && return
        sleep 1
    done
    fail "Three accounts with all mail were expected, but there is: $answer"
}
# The same request that macOS sends when it wants an app to quit. Now and then macOS does not find the app for a moment, and
# then nothing is sent.
request_quit() {
    for _ in $(seq 20); do
        [ "$(osascript -l JavaScript -e "ObjC.import('AppKit'); \$.NSRunningApplication.runningApplicationWithProcessIdentifier($running).terminate")" != true ] || return 0
        sleep 0.2
    done
    fail "macOS did not pass on the request to quit."
}
ended() {
    for _ in $(seq 150); do kill -0 $running 2>/dev/null || { wait $running || fail "InWatch did not end normally."; running=; return; }; sleep 0.1; done
    fail "InWatch did not quit within 15 seconds."
}
close_app() { request_quit; ended; }
clicks() {
    ask 200 "clicks $1"
    echo "  ${1:-sidebar}: $(echo "$answer" | head -1), after $SECONDS seconds"
    echo "$answer" | head -1 | grep -q ' 0 problems' || { echo "$answer" >&2; fail "clicking through ${1:-the sidebar}"; }
}

if [ -d "$work/installed.app" ]; then
    echo "Mail made by the installed version"; open_app installed; complete; close_app
fi
for n in 1 2 3; do echo "Opening InWatch, time $n"; open_app new; complete; clicks ""; close_app; done
echo "Quitting while something is open"
INWATCH_DEMO_EMPTY=1 INWATCH_FOLDER="$work/empty" open_app new; sleep 2; close_app; echo "  adding an account: it quits"
open_app new; complete; ask 30 "key cmd+n"; sleep 2; ask 30 "click 718 695"; sleep 1; close_app; echo "  a question about a draft: it quits"
open_app new; complete; ask 30 "key cmd+2"; sleep 1; ask 30 "key cmd+n"; sleep 2; ask 30 "type Lunch"; sleep 1
request_quit; sleep 2; ask 30 "choose Keep Open"; sleep 2; ask 30 event
[ "$answer" = "open Lunch" ] || fail "The event being written was lost when InWatch was asked to quit: $answer"
request_quit; sleep 2; ask 30 "choose Quit"; ended; echo "  an event that is not saved: it asks, and keeps it"
echo "Clicking through every screen"
open_app new; complete
for s in others search proposals rules settings writing; do clicks $s; done
close_app
echo "Opening InWatch once more after all of that"; open_app new; complete; close_app
echo "All checks passed in $SECONDS seconds."
