#!/bin/sh
# Build Pointback.app (run on a Mac).
#
#   packaging/macos/bundle.sh [--universal] [output-folder]
#
# The default output folder is target/. SIGN_IDENTITY selects a signing
# certificate; without it the app is signed ad hoc, and macOS asks for the
# privacy permissions again after every rebuild.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
universal=0
if [ "${1:-}" = "--universal" ]; then
    universal=1
    shift
fi
target=${CARGO_TARGET_DIR:-$root/target}
out=${1:-$target}
export MACOSX_DEPLOYMENT_TARGET=14.0

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml" | head -n 1)
[ -n "$version" ] || { echo "no version in $root/Cargo.toml" >&2; exit 1; }

app=$out/Pointback.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS"

build() {
    cargo build --release --manifest-path "$root/Cargo.toml" -p pointback "$@"
}
if [ "$universal" = 1 ]; then
    build --target aarch64-apple-darwin
    build --target x86_64-apple-darwin
    lipo -create -output "$app/Contents/MacOS/pointback" \
        "$target/aarch64-apple-darwin/release/pointback" \
        "$target/x86_64-apple-darwin/release/pointback"
else
    # The target is named so that a configured default target cannot move the
    # binary.
    host=$(rustc -vV | sed -n 's/^host: //p')
    build --target "$host"
    cp "$target/$host/release/pointback" "$app/Contents/MacOS/pointback"
fi

sed "s/@VERSION@/$version/g" "$here/Info.plist" > "$app/Contents/Info.plist"
codesign --force --sign "${SIGN_IDENTITY:--}" "$app"
echo "$app"
