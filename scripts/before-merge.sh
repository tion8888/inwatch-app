#!/bin/sh
# What has to pass before a change is merged. GitHub checks only the core, so this is the only check of the apps.
# It opens no window and needs no account. On a Mac, run mac/check.sh or ios/test.sh as well after changing a screen.
set -e
cd "$(dirname "$0")/.."
cargo test --locked --release
[ "$(uname)" = Darwin ] || { echo "The core passed. The apps can be checked only on a Mac."; exit; }
mac/build.sh test
ios/build.sh
echo "The core, the Mac app's tests and the iPhone build passed."
