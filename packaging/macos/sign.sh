#!/usr/bin/env bash
# Sign macOS code with the DeskRust Remote certificate, or ad-hoc without it.
#
# Usage: packaging/macos/sign.sh <path>...
#   Signs each path in the order given (inner code first, the .app last) and
#   verifies the last one.
#
# Environment:
#   SIGNING_P12       base64 of the .p12 made by make-signing-certificate.sh
#   SIGNING_PASSWORD  its password
# Without SIGNING_P12 the signature is ad-hoc: macOS then sees every
# version as a new app and asks for the permissions again. With it set,
# any failure stops here rather than shipping an ad-hoc build by mistake.
#
# Runs on GitHub's macOS runners; it creates a throwaway keychain.
set -euo pipefail

[ "$#" -gt 0 ] || { echo "usage: $0 <path>..." >&2; exit 2; }

identity="-"
if [ -n "${SIGNING_P12:-}" ]; then
  tmp="${RUNNER_TEMP:-$(mktemp -d)}"
  kc="$tmp/deskrust-signing.keychain-db"
  kc_pass="$(openssl rand -hex 16)"
  rm -f "$kc"
  security create-keychain -p "$kc_pass" "$kc"
  security set-keychain-settings -lut 3600 "$kc"
  security unlock-keychain -p "$kc_pass" "$kc"
  p12="$tmp/deskrust-signing.p12"
  printf '%s' "$SIGNING_P12" | base64 --decode > "$p12"
  if ! security import "$p12" -k "$kc" -P "${SIGNING_PASSWORD:-}" -T /usr/bin/codesign; then
    rm -f "$p12"
    echo "::error::cannot import MACOS_SIGNING_P12: wrong file or MACOS_SIGNING_PASSWORD"
    exit 1
  fi
  rm -f "$p12"
  security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$kc_pass" "$kc" >/dev/null
  security list-keychains -d user -s "$kc" $(security list-keychains -d user | tr -d '"')
  # By hash: a self-signed certificate is not trusted, which codesign does
  # not need, but `find-identity -v` would hide it.
  identity="$(security find-identity -p codesigning "$kc" | awk '/\)/ {print $2; exit}')"
  if [ -z "$identity" ]; then
    echo "::error::MACOS_SIGNING_P12 holds no code-signing identity"
    exit 1
  fi
fi

for path in "$@"; do
  codesign --force --sign "$identity" "$path"
done
last="${*: -1}"
codesign --verify --deep --strict --verbose=2 "$last"
codesign -d -r- "$last"

if [ "$identity" = "-" ]; then
  echo "::warning::signed ad-hoc: Macs ask for the permissions again after this update. See packaging/macos/make-signing-certificate.sh"
else
  echo "::notice::signed with the DeskRust Remote certificate"
fi
