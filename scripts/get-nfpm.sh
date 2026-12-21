#!/bin/sh
# Download the pinned nfpm release (checksum-verified) into dist/tools/nfpm. CI and local builds use the same one.
# Usage: scripts/get-nfpm.sh   -> prints the path of the nfpm binary
set -eu
cd "$(dirname "$0")/.."
VER=2.49.2
SHA256=494554fc9105c0bcea5c5e8e6cb9b4ac155ff5b22f27501c9e9e8d8803ca1c15   # nfpm_${VER}_Linux_x86_64.tar.gz, from the release's published digest
DIR=dist/tools
mkdir -p "$DIR"
if [ ! -x "$DIR/nfpm" ]; then
    f="$DIR/nfpm_${VER}_Linux_x86_64.tar.gz"
    curl -fsSL -o "$f" "https://github.com/goreleaser/nfpm/releases/download/v${VER}/nfpm_${VER}_Linux_x86_64.tar.gz"
    echo "$SHA256  $f" | sha256sum -c - >&2
    tar -C "$DIR" -xzf "$f" nfpm
    rm -f "$f"
fi
echo "$PWD/$DIR/nfpm"
