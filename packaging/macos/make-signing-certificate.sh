#!/usr/bin/env bash
# Create the self-signed certificate that signs every macOS release.
#
# Signed with the same certificate, each new version is the same app to
# macOS, so the Accessibility and Input Monitoring permissions given once
# stay across updates. (It does not stop the "unknown developer" warning on
# the first open; only a paid Apple Developer ID does.)
#
# Usage: packaging/macos/make-signing-certificate.sh [folder]
#   folder  where to put the files (default: ~/deskrust-signing). It must
#           not hold them already: nothing is ever overwritten.
#
# Needs openssl. Works on Linux and macOS. The private key never leaves the
# folder; keep it safe and out of the repository. A new certificate means
# giving the permissions on the Mac once more.
set -euo pipefail

dir="${1:-$HOME/deskrust-signing}"
name="DeskRust Remote Signing"

command -v openssl >/dev/null || { echo "openssl is needed" >&2; exit 1; }
umask 077
mkdir -p "$dir"
for f in signing-key.pem signing-cert.pem signing.p12 signing.p12.b64 password.txt; do
  if [ -e "$dir/$f" ]; then
    echo "$dir/$f already exists; nothing was changed." >&2
    echo "Use the files that are there, or give another folder." >&2
    exit 1
  fi
done

openssl rand -base64 24 | tr -d '\n' > "$dir/password.txt"

openssl req -x509 -newkey rsa:2048 -sha256 -days 3650 -nodes \
  -keyout "$dir/signing-key.pem" -out "$dir/signing-cert.pem" \
  -subj "/CN=$name" \
  -addext "basicConstraints=critical,CA:false" \
  -addext "keyUsage=critical,digitalSignature" \
  -addext "extendedKeyUsage=critical,codeSigning" 2>/dev/null

# The older encryption that macOS's `security import` reads.
openssl pkcs12 -export -inkey "$dir/signing-key.pem" -in "$dir/signing-cert.pem" \
  -name "$name" -out "$dir/signing.p12" \
  -keypbe PBE-SHA1-3DES -certpbe PBE-SHA1-3DES -macalg sha1 \
  -passout "file:$dir/password.txt"

openssl base64 -A -in "$dir/signing.p12" -out "$dir/signing.p12.b64"

fingerprint="$(openssl x509 -in "$dir/signing-cert.pem" -noout -fingerprint -sha256 | cut -d= -f2)"

cat <<EOF

Created in $dir:
  signing-key.pem   private key        keep it safe, never share it
  signing-cert.pem  certificate        public
  signing.p12       key + certificate  keep it safe
  signing.p12.b64   the same, as text  goes into a GitHub secret
  password.txt      password of the .p12, goes into a GitHub secret

Certificate SHA-256: $fingerprint

Now add two repository secrets on GitHub (Settings > Secrets and
variables > Actions > New repository secret), or with the gh command:

  gh secret set MACOS_SIGNING_P12      < "$dir/signing.p12.b64"
  gh secret set MACOS_SIGNING_PASSWORD < "$dir/password.txt"

The next release is signed with it. Give the permissions on the Mac once
to that version; later versions keep them.
EOF
