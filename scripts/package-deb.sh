#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PACKAGE_NAME="raptor-code"
BINARIES=("raptor" "raptorcode")

cd "$ROOT_DIR"
umask 022

if ! command -v dpkg-deb >/dev/null 2>&1; then
  echo "error: dpkg-deb is required to build a Debian package" >&2
  exit 1
fi

VERSION="${RAPTOR_VERSION:-$(awk -F' = ' '/^version = / { gsub(/"/, "", $2); print $2; exit }' Cargo.toml)}"
ARCH="${DEB_ARCH:-$(dpkg --print-architecture)}"
BUILD_ROOT="$ROOT_DIR/target/debian"
PACKAGE_ROOT="$BUILD_ROOT/${PACKAGE_NAME}_${VERSION}_${ARCH}"
OUTPUT_DIR="$ROOT_DIR/dist"
OUTPUT_FILE="$OUTPUT_DIR/${PACKAGE_NAME}_${VERSION}_${ARCH}.deb"

if [[ -z "$VERSION" ]]; then
  echo "error: could not determine package version from Cargo.toml" >&2
  exit 1
fi

cargo build --release -p raptor-cli --bin raptor --bin raptorcode

rm -rf "$PACKAGE_ROOT"
mkdir -p \
  "$PACKAGE_ROOT/DEBIAN" \
  "$PACKAGE_ROOT/usr/bin" \
  "$PACKAGE_ROOT/usr/share/icons/hicolor/scalable/apps" \
  "$PACKAGE_ROOT/usr/share/metainfo" \
  "$PACKAGE_ROOT/usr/share/doc/$PACKAGE_NAME" \
  "$OUTPUT_DIR"

for binary in "${BINARIES[@]}"; do
  install -m 0755 "$ROOT_DIR/target/release/$binary" "$PACKAGE_ROOT/usr/bin/$binary"
done

install -m 0644 "$ROOT_DIR/README.md" "$PACKAGE_ROOT/usr/share/doc/$PACKAGE_NAME/README.md"
install -m 0644 "$ROOT_DIR/CHANGELOG.md" "$PACKAGE_ROOT/usr/share/doc/$PACKAGE_NAME/CHANGELOG.md"
install -m 0644 "$ROOT_DIR/LICENSE-MIT" "$PACKAGE_ROOT/usr/share/doc/$PACKAGE_NAME/LICENSE-MIT"
install -m 0644 "$ROOT_DIR/LICENSE-APACHE" "$PACKAGE_ROOT/usr/share/doc/$PACKAGE_NAME/LICENSE-APACHE"
install -m 0644 "$ROOT_DIR/THIRD-PARTY-NOTICES.md" "$PACKAGE_ROOT/usr/share/doc/$PACKAGE_NAME/THIRD-PARTY-NOTICES.md"

# Machine-readable copyright file (DEP-5), as Debian tooling expects.
cat >"$PACKAGE_ROOT/usr/share/doc/$PACKAGE_NAME/copyright" <<'COPYRIGHT'
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: RaptorCode
Source: https://github.com/RaptorLabsHQ/raptorcode

Files: *
Copyright: 2026 Bob Vasic
License: MIT or Apache-2.0
 The full license texts are installed next to this file as LICENSE-MIT and
 LICENSE-APACHE. Third-party components keep their own permissive licenses;
 see THIRD-PARTY-NOTICES.md.
COPYRIGHT
chmod 0644 "$PACKAGE_ROOT/usr/share/doc/$PACKAGE_NAME/copyright"
install -m 0644 "$ROOT_DIR/assets/raptorcode-icon.svg" "$PACKAGE_ROOT/usr/share/icons/hicolor/scalable/apps/dev.raptorlabs.raptorcode.svg"
install -m 0644 "$ROOT_DIR/packaging/dev.raptorlabs.raptorcode.metainfo.xml" "$PACKAGE_ROOT/usr/share/metainfo/dev.raptorlabs.raptorcode.metainfo.xml"

INSTALLED_SIZE="$(du -sk "$PACKAGE_ROOT/usr" | awk '{ print $1 }')"

cat >"$PACKAGE_ROOT/DEBIAN/control" <<CONTROL
Package: $PACKAGE_NAME
Version: $VERSION
Section: devel
Priority: optional
Architecture: $ARCH
Maintainer: Bob Vasic <17962121+bobvasic@users.noreply.github.com>
Depends: libc6 (>= 2.31), ca-certificates, git
Installed-Size: $INSTALLED_SIZE
Homepage: https://raptorlabs.dev
Vcs-Git: https://github.com/RaptorLabsHQ/raptorcode.git
Description: Open-source autonomous AI coding agent for DeepSeek V4
 RaptorCode is a local-first, supervised AI coding terminal: one agent or a
 four-specialist swarm working in git worktrees, with your own DeepSeek key.
 It installs the raptor and raptorcode commands.
CONTROL

dpkg-deb --build --root-owner-group "$PACKAGE_ROOT" "$OUTPUT_FILE"

echo "$OUTPUT_FILE"
