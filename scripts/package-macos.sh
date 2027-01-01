#!/bin/bash
# Builds RustyStudio.app for Apple silicon and Intel, and packs it:
#
#   target/package/RustyStudio-<version>-macos-universal.zip
#   target/package/RustyStudio-<version>-macos-universal.dmg
#
# Runs on macOS with the command line tools of Xcode, and needs both targets of Rust:
#
#   rustup target add aarch64-apple-darwin x86_64-apple-darwin
#
# The application is not signed with a certificate, because that takes a paid account at Apple. It
# only gets an "ad hoc" signature, without which Apple silicon would not run it at all. README.md
# tells how to open it.

set -euo pipefail
cd "$(dirname "$0")/.."

export MACOSX_DEPLOYMENT_TARGET=11.0
targets=(aarch64-apple-darwin x86_64-apple-darwin)
version=$(cargo metadata --format-version 1 --no-deps --locked |
    python3 -c 'import json, sys
packages = json.load(sys.stdin)["packages"]
print(next(p["version"] for p in packages if p["name"] == "rustystudio"))')
name="RustyStudio-$version-macos-universal"
output=target/package
staging=$output/macos
contents=$staging/RustyStudio.app/Contents

# What an earlier run has left.
rm -rf "${output:?}/macos"
rm -f "${output:?}/${name:?}.zip" "${output:?}/${name:?}.dmg"
mkdir -p "$contents/MacOS" "$contents/Resources"

programs=()
for target in "${targets[@]}"; do
    cargo build --release --locked --target "$target"
    programs+=("target/$target/release/rustystudio")
done
lipo -create "${programs[@]}" -output "$contents/MacOS/rustystudio"
strip -x "$contents/MacOS/rustystudio"

sed "s/@VERSION@/$version/g" packaging/macos/Info.plist > "$contents/Info.plist"
plutil -lint "$contents/Info.plist"
cp assets/icon.icns "$contents/Resources/icon.icns"
cp LICENSE "$contents/Resources/LICENSE.txt"
python3 scripts/third-party-notices.py "${targets[0]}" "$contents/Resources/THIRD-PARTY.txt"

codesign --force --sign - "$staging/RustyStudio.app"
codesign --verify --strict --verbose=2 "$staging/RustyStudio.app"

# ditto keeps what an application needs, unlike zip.
ditto -c -k --keepParent "$staging/RustyStudio.app" "$output/$name.zip"
# In a disk image, the application is dragged onto the link.
ln -s /Applications "$staging/Applications"
hdiutil create -volname "RustyStudio $version" -srcfolder "$staging" -format UDZO -ov \
    "$output/$name.dmg"
ls -l "$output/$name".*
