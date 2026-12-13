#!/usr/bin/env bash
# Downloads the pinned Codex adapter into a directory, beside `naftxd`.
#
#   scripts/fetch-codex-adapter.sh [directory]    (default: target/debug)
#
# Release archives are built with this script too. The adapter is a single
# executable with Codex built in; on Linux it comes with `codex-resources/bwrap`,
# the sandbox helper Codex runs commands in, which is kept beside it.
#
# This is Zed's Rust adapter, the last release with standalone executables. Its
# successor (agentclientprotocol/codex-acp) is published to npm only.
#
# To upgrade, change the version and every checksum. GitHub lists them:
#   gh api repos/zed-industries/codex-acp/releases/tags/vX.Y.Z \
#     --jq '.assets[] | "\(.name) \(.digest)"'
set -euo pipefail

version=0.16.0
releases=https://github.com/zed-industries/codex-acp/releases/download

destination=${1:-$(dirname "$0")/../target/debug}
target=$(rustc -vV | sed -n 's/^host: //p')
binary=codex-acp
resources=()

case "$target" in
  x86_64-pc-windows-msvc)
    extension=zip
    checksum=8f290b2956c9276c1748199641b87005e2236b04a22c23050473a2c7fad59cd7
    ;;
  aarch64-pc-windows-msvc)
    extension=zip
    checksum=1640fac9ff4893a9aed895ad3e8d529a7b8cdad4f65ff85d3b5c69323857e7b4
    ;;
  x86_64-apple-darwin)
    extension=tar.gz
    checksum=212fafcf971c75cd4f5060be2d5951bc322f71c49028dbd2531931494c33c784
    ;;
  aarch64-apple-darwin)
    extension=tar.gz
    checksum=377f1137945b54d8e689cb600767f6dcfe6e548e01c1f29018862c009c692c8d
    ;;
  x86_64-unknown-linux-gnu)
    extension=tar.gz
    checksum=0a9ad6c31ec9b2b87dccb7e9da3faf5d387e74470d24dbced75a160ed7b22d06
    resources=(codex-resources/bwrap)
    ;;
  aarch64-unknown-linux-gnu)
    extension=tar.gz
    checksum=cb72820f53c91a63982a804bd6ab251bde51bc9371d8e638946f02d7d78580b5
    resources=(codex-resources/bwrap)
    ;;
  *)
    echo "no Codex adapter is pinned for $target" >&2
    exit 1
    ;;
esac
case "$target" in
  *-windows-*) binary=$binary.exe ;;
esac

asset=codex-acp-$version-$target.$extension
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
archive=$work/$asset

echo "Downloading Codex adapter $version for $target"
curl --fail --silent --show-error --location --retry 3 \
  --output "$archive" "$releases/v$version/$asset"

if command -v sha256sum > /dev/null; then
  actual=$(sha256sum < "$archive")
else
  actual=$(shasum -a 256 < "$archive")
fi
if [ "${actual%% *}" != "$checksum" ]; then
  echo "checksum mismatch for $asset: refusing to install it" >&2
  exit 1
fi

case "$extension" in
  zip) unzip -q "$archive" "$binary" -d "$work" ;;
  *) tar -xzf "$archive" -C "$work" "$binary" "${resources[@]}" ;;
esac

mkdir -p "$destination"
chmod +x "$work/$binary"
mv -f "$work/$binary" "$destination/$binary"
for resource in "${resources[@]}"; do
  mkdir -p "$destination/$(dirname "$resource")"
  chmod +x "$work/$resource"
  mv -f "$work/$resource" "$destination/$resource"
done
echo "Installed $destination/$binary"
