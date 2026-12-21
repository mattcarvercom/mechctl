#!/bin/sh
# After a GitHub release v<version> is published, point both PKGBUILDs at it and fill in the checksums.
# Usage: scripts/aur-update.sh 0.2.0 [owner/repo]   (default repo: mattcarvercom/mechctl)
# Then copy packaging/arch/mechctl and packaging/arch/mechctl-bin into the AUR git repos and run `makepkg --printsrcinfo > .SRCINFO`.
# Needs a published release; not exercised yet (there is no GitHub release).
set -eu
cd "$(dirname "$0")/.."
VER=${1:?usage: aur-update.sh VERSION [owner/repo]}
REPO=${2:-mattcarvercom/mechctl}
BASE="https://github.com/$REPO"

src=$(curl -fsSL "$BASE/archive/refs/tags/v$VER.tar.gz" | sha256sum | awk '{print $1}')
bin=$(curl -fsSL "$BASE/releases/download/v$VER/mechctl-$VER-x86_64-linux.tar.gz.sha256" | awk '{print $1}')
[ ${#src} -eq 64 ] && [ ${#bin} -eq 64 ] || { echo "could not read both checksums" >&2; exit 1; }

sed -i -e "s/^pkgver=.*/pkgver=$VER/" -e "s/^pkgrel=.*/pkgrel=1/" -e "s/^sha256sums=.*/sha256sums=('$src')/" packaging/arch/mechctl/PKGBUILD
sed -i -e "s/^pkgver=.*/pkgver=$VER/" -e "s/^pkgrel=.*/pkgrel=1/" -e "s/^sha256sums=.*/sha256sums=('$bin')/" packaging/arch/mechctl-bin/PKGBUILD
echo "mechctl     $VER  $src"
echo "mechctl-bin $VER  $bin"
