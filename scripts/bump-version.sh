#!/bin/sh
# Set the workspace version. Does not commit or tag: it tells you what to do next.
# Usage: scripts/bump-version.sh 0.2.0
set -eu
cd "$(dirname "$0")/.."
NEW="${1:-}"
echo "$NEW" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$' || { echo "usage: $0 MAJOR.MINOR.PATCH (e.g. 0.2.0)" >&2; exit 2; }
OLD=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
[ "$OLD" != "$NEW" ] || { echo "already at $NEW" >&2; exit 1; }
sed -i "0,/^version = \"$OLD\"/s//version = \"$NEW\"/" Cargo.toml
# the crates name each other with a version too (path dependencies), and it has to follow
sed -i "s|\(path = \"\.\./[^\"]*\"\)|\1|; s|version = \"$OLD\", path = \"\.\./|version = \"$NEW\", path = \"../|" crates/*/Cargo.toml
cargo update --workspace --offline >/dev/null 2>&1 || cargo check --workspace >/dev/null
echo "version: $OLD -> $NEW"
echo
echo "next:"
echo "  1. move the [Unreleased] notes in CHANGELOG.md under a new '## [$NEW] - $(date +%F)' heading"
echo "  2. scripts/check.sh"
echo "  3. git commit -am 'Release $NEW' && git tag -a v$NEW -m 'mechctl $NEW'"
echo "  4. git push && git push origin v$NEW        (the tag triggers the release workflow)"
