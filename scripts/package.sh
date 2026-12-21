#!/bin/sh
# Build the .deb and .rpm from the release binaries: dist/mechctl_<ver>_<arch>.deb, dist/mechctl-<ver>-1.<arch>.rpm (+ .sha256).
# Needs nfpm: scripts/get-nfpm.sh fetches the pinned one, or set NFPM=/path/to/nfpm.
# Packages install under /usr (not /usr/local like the tarball's install.sh), so unit paths are rewritten here.
set -eu
cd "$(dirname "$0")/.."

cargo build --release --locked
VERSION=$(target/release/mechctl --version | awk '{print $2}')
case "$(uname -m)" in
    x86_64) ARCH=amd64 ;;
    aarch64) ARCH=arm64 ;;
    *) echo "unsupported architecture $(uname -m)" >&2; exit 1 ;;
esac
NFPM=${NFPM:-$(scripts/get-nfpm.sh)}

S=dist/stage
rm -rf "$S"
mkdir -p "$S/root" "$S/doc"
install -D -m 755 target/release/mechctl "$S/root/usr/bin/mechctl"
install -D -m 755 target/release/mechgui "$S/root/usr/bin/mechgui"
sed 's|/usr/local/bin|/usr/bin|g' packaging/mechctl.service > "$S/mechctl.service"
install -D -m 644 "$S/mechctl.service" "$S/root/usr/lib/systemd/system/mechctl.service"
sed 's|/usr/local/bin|/usr/bin|g' packaging/mechgui.service > "$S/mechgui.service"
install -D -m 644 "$S/mechgui.service" "$S/root/usr/lib/systemd/user/mechgui.service"
sed 's|/usr/local/bin|/usr/bin|g' packaging/mechctl-sleep.sh > "$S/sleep"
install -D -m 755 "$S/sleep" "$S/root/usr/lib/systemd/system-sleep/mechctl"
printf 'acpi_call\n' > "$S/modules"
install -D -m 644 "$S/modules" "$S/root/usr/lib/modules-load.d/mechctl.conf"
install -D -m 644 packaging/mechgui.desktop "$S/root/usr/share/applications/mechgui.desktop"
(cd packaging/icons && find hicolor -type f) | while read -r f; do
    install -D -m 644 "packaging/icons/$f" "$S/root/usr/share/icons/$f"
done
install -m 644 LICENSE README.md CHANGELOG.md docs/ec-notes.md "$S/doc/"
install -m 644 crates/mechgui/assets/fonts/OFL.txt "$S/doc/Manrope-OFL.txt"
rm -f "$S/mechctl.service" "$S/mechgui.service" "$S/sleep" "$S/modules"

mkdir -p dist
for fmt in deb rpm; do
    VERSION="$VERSION" ARCH="$ARCH" "$NFPM" package --config packaging/pkg/nfpm.yaml --packager "$fmt" --target dist/
done
rm -rf "$S"
for f in dist/mechctl_*.deb dist/mechctl-*.rpm; do ( cd dist && sha256sum "$(basename "$f")" > "$(basename "$f").sha256" ); done
echo "packaged mechctl $VERSION"
ls -l dist/*.deb dist/*.rpm
