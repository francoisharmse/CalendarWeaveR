#!/bin/bash
# dev-sign.sh - LOCAL DEVELOPMENT ONLY.
#
# Creates a self-signed code-signing certificate in the login keychain so that
# rebuilds keep a stable macOS TCC identity (Calendar/Accessibility grants
# survive rebuilds). This certificate is not a distribution identity: it is
# self-signed, its password below is not a secret (the cert only ever lives in
# the developer's own keychain), and apps signed with it will not pass
# Gatekeeper on other machines. End-user releases must use a Developer ID
# Application certificate plus notarization - see docs/PACKAGING.md.
set -euo pipefail
CERT_NAME="${CALENDARWEAVER_DEV_CERT:-CalendarWeaveR Dev}"
MODE="${1:-ensure}"
APP_PATH="${2:-}"

cert_exists() { security find-certificate -c "$CERT_NAME" login.keychain-db >/dev/null 2>&1; }

if ! cert_exists; then
  echo "Creating self-signed code-signing certificate '$CERT_NAME' in the login keychain."
  TMP="$(mktemp -d /tmp/calendarweaver-cert.XXXXXX)"
  trap 'rm -rf "$TMP"' EXIT
  cat > "$TMP/openssl.cnf" <<EOF_CERT
[ req ]
distinguished_name = dn
x509_extensions = codesign
prompt = no
[ dn ]
CN = $CERT_NAME
[ codesign ]
basicConstraints = critical,CA:FALSE
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,codeSigning
subjectKeyIdentifier = hash
EOF_CERT
  openssl req -x509 -newkey rsa:2048 -nodes -days 3650 \
    -keyout "$TMP/key.pem" -out "$TMP/cert.pem" -config "$TMP/openssl.cnf" >/dev/null 2>&1
  legacy_flag=()
  if openssl pkcs12 -help 2>&1 | grep -q -- '-legacy'; then
    legacy_flag=(-legacy)
  fi
  openssl pkcs12 -export "${legacy_flag[@]}" -inkey "$TMP/key.pem" -in "$TMP/cert.pem" \
    -out "$TMP/cert.p12" -passout pass:calendarweaver-dev >/dev/null 2>&1
  security import "$TMP/cert.p12" -k login.keychain-db -P calendarweaver-dev -T /usr/bin/codesign >/dev/null
  echo "Certificate installed. macOS may ask once to trust keychain use by codesign."
fi

if [[ "$MODE" == "sign" ]]; then
  [[ -n "$APP_PATH" && -d "$APP_PATH" ]] || { echo "usage: $0 sign path/to/CalendarWeaveR.app" >&2; exit 2; }
  codesign --force --deep --sign "$CERT_NAME" --timestamp=none "$APP_PATH"
  codesign --verify --deep --strict --verbose=2 "$APP_PATH"
  echo "Signed $APP_PATH with stable development identity '$CERT_NAME'."
else
  echo "Development signing identity is available: $CERT_NAME"
fi
