#!/bin/sh
# Collects the license notices of the software inside the apps. Run it after changing Cargo.lock or the version of FluidAudio.
# Needs cargo-about 0.9 (`cargo install --locked cargo-about --features cli`) and git. The iPhone app shows every file in
# KokoroLite/Notices. mac/build.sh copies those that apply to the Mac into the app.
set -e
cd "$(dirname "$0")/.."
notices=apple/KokoroLite/Sources/KokoroLite/Notices
work=$(mktemp -d) && trap 'rm -rf "$work"' EXIT

cargo about generate --locked --fail -c licenses/about.toml -m crates/inwatch-bridge/Cargo.toml licenses/about.hbs -o "$work/rust"
# The database is C code inside a crate that only helps to build it, so cargo-about does not count it.
crates=$(cargo metadata --format-version 1 --locked | tr '"' '\n' | grep '/sqlcipher-src-[^/]*/Cargo.toml$' | sort -u)
[ -n "$crates" ] || { echo "The source of SQLCipher was not found." >&2; exit 1; }
# Two versions of it can be in Cargo.lock. Their licenses are the same.
from=$(dirname "$(echo "$crates" | tail -1)")/sqlcipher
{
    cat "$work/rust"
    for part in sqlcipher libtomcrypt; do
        printf '%s\n\n%s\n\n' ------------------------------------------------------------------------ "$part, inside the database"
        cat "$from/LICENSE-$part"
        echo
    done
} > "$work/all"
cp "$work/all" "$notices/Rust libraries.txt"

version=$(sed -n 's/.*FluidAudio", exact: "\([^"]*\)".*/\1/p' apple/ReadAloud/Package.swift)
git -c advice.detachedHead=false clone -q --depth 1 --branch "v$version" https://github.com/FluidInference/FluidAudio.git "$work/fluid"
{
    echo "FluidAudio $version runs the natural voices on the Mac. https://github.com/FluidInference/FluidAudio"
    echo
    cat "$work/fluid/LICENSE"
    printf '\n%s\n\n%s\n\n' ------------------------------------------------------------------------ "fastcluster, inside FluidAudio"
    cat "$work/fluid/ThirdPartyLicenses/fastcluster-LICENSE.md"
} > licenses/FluidAudio.txt
echo "Wrote $notices/Rust libraries.txt and licenses/FluidAudio.txt"
