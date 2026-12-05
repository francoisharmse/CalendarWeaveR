#!/bin/bash
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

run_tauri() {
  if command -v cargo-tauri >/dev/null 2>&1; then
    cargo tauri "$@"
  elif [[ -x node_modules/.bin/tauri ]]; then
    node_modules/.bin/tauri "$@"
  else
    npx --yes --package=@tauri-apps/cli@2.13.0 -- tauri "$@"
  fi
}

identity="${APPLE_SIGNING_IDENTITY:-}"
if [[ -z "$identity" ]]; then
  identity="$(security find-identity -v -p codesigning 2>/dev/null | sed -n 's/.*\"\(Developer ID Application:.*\)\".*/\\1/p' | head -1 || true)"
fi

if [[ -n "$identity" ]]; then
  echo "Using release signing identity: $identity"
  export APPLE_SIGNING_IDENTITY="$identity"
  release_signed=1
else
  echo "No Developer ID Application identity found."
  echo "Falling back to stable local-development signing. TCC grants survive rebuilds signed by that same certificate."
  scripts/dev-sign.sh ensure >/dev/null
  export APPLE_SIGNING_IDENTITY="${CALENDARWEAVER_DEV_CERT:-CalendarWeaveR Dev}"
  release_signed=0
fi

run_tauri build --bundles dmg

dmg=""
for f in src-tauri/target/release/bundle/dmg/*.dmg; do
  [[ -f "$f" ]] && dmg="$f" && break
done
[[ -n "$dmg" ]] || { echo "DMG not found under src-tauri/target/release/bundle/dmg" >&2; exit 1; }

if [[ "$release_signed" == 1 && -n "${APPLE_ID:-}" && -n "${APPLE_PASSWORD:-}" && -n "${APPLE_TEAM_ID:-}" ]]; then
  echo "Notarizing $(basename "$dmg")..."
  xcrun notarytool submit "$dmg" --apple-id "$APPLE_ID" --password "$APPLE_PASSWORD" --team-id "$APPLE_TEAM_ID" --wait
  xcrun stapler staple "$dmg"
  xcrun stapler validate "$dmg"
else
  echo "Notarization skipped. For release builds set APPLE_ID, APPLE_PASSWORD (app-specific password), and APPLE_TEAM_ID."
fi

# Copy to a version-stable filename so GitHub's releases/latest/download/<asset> URL never changes.
stable_dmg="$(dirname "$dmg")/CalendarWeaveR_aarch64.dmg"
cp "$dmg" "$stable_dmg"
echo "Stable-name copy (upload this as the release asset): $stable_dmg"

echo "Built: $dmg"
codesign -dv --verbose=2 "$dmg" 2>&1 | sed -n '1,12p' || true
if [[ "$release_signed" == 1 ]]; then
  spctl -a -vv "$dmg" 2>&1 || true
else
  echo "Gatekeeper assessment is expected to reject self-signed development builds; release distribution requires Developer ID + notarization."
fi
