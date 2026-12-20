#!/bin/sh
# Build a release and package it: dist/mechctl-<version>-<arch>-linux.tar.gz (+ .sha256).
# The tarball holds bin/, packaging/ (units, install.sh), LICENSE, README, docs/img and the font licence, and
# `packaging/install.sh` inside it installs the prebuilt binaries without needing cargo.
# Usage: scripts/build.sh            (version comes from the build: see crates/mech-core/build.rs)
#        MECHCTL_BUILD_VERSION=0.2.0 scripts/build.sh   (override, e.g. for packagers)
set -eu
cd "$(dirname "$0")/.."

cargo build --release --locked

# Ask the binary what it is, so the file name can never disagree with --version.
VERSION=$(target/release/mechctl --version | awk '{print $2}')
SAFE=$(printf '%s' "$VERSION" | tr '+' '-')       # '+' is awkward in file names and release assets
NAME="mechctl-$SAFE-$(uname -m)-linux"
OUT="dist/$NAME"

rm -rf "$OUT" "$OUT.tar.gz" "$OUT.tar.gz.sha256"
mkdir -p "$OUT/bin" "$OUT/packaging" "$OUT/docs/img" "$OUT/licenses"
install -m 755 target/release/mechctl target/release/mechgui "$OUT/bin/"
install -m 755 packaging/install.sh packaging/mechctl-sleep.sh "$OUT/packaging/"
install -m 644 packaging/mechctl.service packaging/mechgui.service packaging/mechgui.desktop "$OUT/packaging/"
cp -r packaging/icons "$OUT/packaging/icons"
install -m 644 LICENSE README.md CHANGELOG.md "$OUT/"
install -m 644 docs/ec-notes.md "$OUT/docs/"
install -m 644 docs/img/*.png "$OUT/docs/img/"
install -m 644 crates/mechgui/assets/fonts/OFL.txt "$OUT/licenses/Manrope-OFL.txt"

tar -C dist -czf "$OUT.tar.gz" "$NAME"
( cd dist && sha256sum "$NAME.tar.gz" > "$NAME.tar.gz.sha256" )
rm -rf "$OUT"
echo "built mechctl $VERSION"
ls -l "dist/$NAME.tar.gz" "dist/$NAME.tar.gz.sha256"
