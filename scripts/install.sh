#!/usr/bin/env bash
# Install asweep from GitHub Releases (Linux x86_64, macOS Apple Silicon / Intel).
#
# Usage:
#   curl -fsSL https://github.com/anvarkk/asweep/releases/latest/download/install.sh -o install.sh
#   less install.sh        # review before running
#   bash install.sh
#
# Environment:
#   ASWEEP_VERSION      release version without leading "v" (default: latest)
#   ASWEEP_INSTALL_DIR  target directory (default: ~/.local/bin)
set -euo pipefail

REPO="anvarkk/asweep"
INSTALL_DIR="${ASWEEP_INSTALL_DIR:-$HOME/.local/bin}"
VERSION="${ASWEEP_VERSION:-}"

say() { printf '==> %s\n' "$*"; }
fail() { printf 'error: %s\n' "$*" >&2; exit 1; }

command -v curl >/dev/null 2>&1 || fail "curl is required."
command -v tar >/dev/null 2>&1 || fail "tar is required."

os="$(uname -s)"
arch="$(uname -m)"
case "$os" in
  Linux)
    case "$arch" in
      x86_64 | amd64) target="x86_64-unknown-linux-gnu" ;;
      *) fail "Unsupported Linux architecture '$arch'; asweep publishes x86_64 Linux builds only." ;;
    esac
    ext="tar.gz"
    ;;
  Darwin)
    case "$arch" in
      arm64 | aarch64) target="aarch64-apple-darwin" ;;
      x86_64) target="x86_64-apple-darwin" ;;
      *) fail "Unsupported macOS architecture '$arch'." ;;
    esac
    ext="tar.gz"
    ;;
  *)
    fail "Unsupported operating system '$os'. On Windows use install.ps1."
    ;;
esac

if [ -z "$VERSION" ]; then
  say "Looking up the latest asweep release"
  tag_url="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "https://github.com/$REPO/releases/latest")" ||
    fail "Could not resolve the latest release."
  tag="${tag_url##*/}"
  VERSION="${tag#v}"
fi
VERSION="${VERSION#v}"
case "$VERSION" in
  "" | *[!0-9A-Za-z.+-]*) fail "Invalid version '$VERSION'." ;;
esac
TAG="v$VERSION"
ASSET="asweep-$VERSION-$target.$ext"
BASE_URL="https://github.com/$REPO/releases/download/$TAG"

say "Installing asweep $VERSION ($target) into $INSTALL_DIR"

tmp="$(mktemp -d "${TMPDIR:-/tmp}/asweep-install.XXXXXX")"
cleanup() { rm -rf "$tmp"; }
trap cleanup EXIT

say "Downloading $ASSET"
curl -fsSL "$BASE_URL/$ASSET" -o "$tmp/$ASSET"
say "Downloading SHA256SUMS.txt"
curl -fsSL "$BASE_URL/SHA256SUMS.txt" -o "$tmp/SHA256SUMS.txt"

expected="$(awk -v asset="$ASSET" '{ name=$2; sub(/^\*/, "", name); sub(/^.*\//, "", name); if (name == asset) { print tolower($1); exit } }' "$tmp/SHA256SUMS.txt")"
[ -n "$expected" ] || fail "SHA256SUMS.txt has no entry for $ASSET; refusing to install an unverified archive."
if command -v sha256sum >/dev/null 2>&1; then
  actual="$(sha256sum "$tmp/$ASSET" | awk '{ print tolower($1) }')"
elif command -v shasum >/dev/null 2>&1; then
  actual="$(shasum -a 256 "$tmp/$ASSET" | awk '{ print tolower($1) }')"
else
  fail "Neither sha256sum nor shasum is available to verify the archive."
fi
[ "$actual" = "$expected" ] || fail "Checksum mismatch for $ASSET (expected $expected, got $actual)."
say "SHA-256 verified"

mkdir -p "$tmp/extract"
tar -xzf "$tmp/$ASSET" -C "$tmp/extract"
src="$tmp/extract/asweep-$VERSION-$target"
[ -d "$src" ] || src="$(find "$tmp/extract" -mindepth 1 -maxdepth 1 -type d -print -quit)"
[ -d "$src" ] || fail "Unexpected archive layout."

mkdir -p "$INSTALL_DIR"
for bin in asweep agentsweep asweep-desktop; do
  if [ -f "$src/$bin" ]; then
    cp "$src/$bin" "$INSTALL_DIR/$bin.tmp.$$"
    chmod 755 "$INSTALL_DIR/$bin.tmp.$$"
    mv -f "$INSTALL_DIR/$bin.tmp.$$" "$INSTALL_DIR/$bin"
    if [ "$os" = "Darwin" ] && command -v xattr >/dev/null 2>&1; then
      xattr -d com.apple.quarantine "$INSTALL_DIR/$bin" >/dev/null 2>&1 || true
    fi
  fi
done
[ -f "$INSTALL_DIR/asweep" ] || fail "Archive did not contain asweep."

printf '\nInstalled asweep %s to %s\n' "$VERSION" "$INSTALL_DIR"
printf '  binaries: asweep, agentsweep, asweep-desktop\n'
case ":$PATH:" in
  *":$INSTALL_DIR:"*) path_ready=1 ;;
  *) path_ready=0 ;;
esac
if [ "$path_ready" -eq 0 ]; then
  printf '\n%s is not on your PATH yet. Add it to your shell profile, for example:\n' "$INSTALL_DIR"
  case "${SHELL:-}" in
    */zsh) printf '  echo '\''export PATH="%s:$PATH"'\'' >> ~/.zshrc\n' "$INSTALL_DIR" ;;
    */bash) printf '  echo '\''export PATH="%s:$PATH"'\'' >> ~/.bashrc\n' "$INSTALL_DIR" ;;
    *) printf '  export PATH="%s:$PATH"\n' "$INSTALL_DIR" ;;
  esac
  printf 'Then open a new terminal and run:\n'
else
  printf '\nCheck the installation:\n'
fi
printf '  asweep --version\n  asweep doctor\n'
printf '  asweep-desktop   # desktop window (needs GTK 3 on Linux: libgtk-3-0)\n'
