#!/usr/bin/env bash
# Downloads the pinned Claude adapter into a directory, beside `naftxd`.
#
#   scripts/fetch-claude-adapter.sh [directory]    (default: target/debug)
#
# Release archives are built with this script too. Only the adapter is kept:
# NAFTX runs the user's own `claude`, so the copy in the download is discarded.
#
# To upgrade, change the version and every checksum. GitHub lists them:
#   gh api repos/agentclientprotocol/claude-agent-acp/releases/tags/vX.Y.Z \
#     --jq '.assets[] | "\(.name) \(.digest)"'
set -euo pipefail

version=0.113.0
releases=https://github.com/agentclientprotocol/claude-agent-acp/releases/download

destination=${1:-$(dirname "$0")/../target/debug}
target=$(rustc -vV | sed -n 's/^host: //p')
binary=claude-agent-acp

case "$target" in
  x86_64-pc-windows-*)
    asset=windows-x64.zip
    checksum=810aef1f0dfb6e6c4479d8075e075f3a0bd23df35ee088a3d0407f1db219e0f1
    ;;
  aarch64-pc-windows-*)
    asset=windows-arm64.zip
    checksum=27f4731ccf32fcddb8abd87598c1fb76ba7aa757694672b433f9582f8e5f57c7
    ;;
  x86_64-apple-darwin)
    asset=darwin-x64.zip
    checksum=3ecfe12daa3171bc9a2dbdb07b616ac053e360aa548f69c61f051b8450d9078b
    ;;
  aarch64-apple-darwin)
    asset=darwin-arm64.zip
    checksum=68064a101b35cb4b671861270909435c083fdcd35701043394d6e376b192b482
    ;;
  x86_64-unknown-linux-gnu)
    asset=linux-x64.tar.gz
    checksum=493595c4caef6dfb5d20f187ae96f887188262a281b0db95bb794d1977ddaf02
    ;;
  aarch64-unknown-linux-gnu)
    asset=linux-arm64.tar.gz
    checksum=b695145e2ef07bb8ff9ce8aa9277e5538ff834a6c625fc4b5710116ded228abf
    ;;
  *)
    echo "no Claude adapter is pinned for $target" >&2
    exit 1
    ;;
esac
case "$target" in
  *-windows-*) binary=$binary.exe ;;
esac

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
archive=$work/claude-agent-acp-$asset

echo "Downloading Claude adapter $version for $target"
curl --fail --silent --show-error --location --retry 3 \
  --output "$archive" "$releases/v$version/claude-agent-acp-$asset"

if command -v sha256sum > /dev/null; then
  actual=$(sha256sum < "$archive")
else
  actual=$(shasum -a 256 < "$archive")
fi
if [ "${actual%% *}" != "$checksum" ]; then
  echo "checksum mismatch for $asset: refusing to install it" >&2
  exit 1
fi

case "$asset" in
  *.zip) unzip -q "$archive" "$binary" -d "$work" ;;
  *) tar -xzf "$archive" -C "$work" "$binary" ;;
esac

mkdir -p "$destination"
chmod +x "$work/$binary"
mv -f "$work/$binary" "$destination/$binary"
echo "Installed $destination/$binary"
