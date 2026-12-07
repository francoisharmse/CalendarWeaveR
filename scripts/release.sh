#!/bin/bash
# Release CalendarWeaveR: scripts/release.sh 0.1.2
# Does: bump -> PR to main -> merge -> tag -> build -> GitHub release -> verify.
# Cargo.toml is the single source of truth for the version (tauri.conf.json inherits it).
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION="${1:-}"
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "usage: scripts/release.sh X.Y.Z" >&2; exit 1; }
TAG="v$VERSION"

# tauri.conf.json must not pin its own version (it would win over Cargo.toml).
if grep -q '^  "version"' src-tauri/tauri.conf.json; then
  echo 'error: tauri.conf.json has a "version" key; remove it — Cargo.toml is the source of truth' >&2
  exit 1
fi

# Refuse to release with unrelated uncommitted changes: the binary must match the tagged source.
dirty=$(git status --porcelain | grep -v -e '^?? scripts/release.sh' -e '^ M src-tauri/Cargo.toml' -e '^ M src-tauri/Cargo.lock' -e '^ M src-tauri/tauri.conf.json' -e '^M  src-tauri/Cargo.toml' -e '^M  src-tauri/Cargo.lock' -e '^M  src-tauri/tauri.conf.json' || true)
[[ -z "$dirty" ]] || { echo "error: uncommitted changes outside version files — commit or stash first:" >&2; echo "$dirty" >&2; exit 1; }

# 1. Bump version in Cargo.toml (+ Cargo.lock via cargo check).
python3 - "$VERSION" <<'PY'
import re, sys
v = sys.argv[1]
p = 'src-tauri/Cargo.toml'
s = open(p).read()
m = re.search(r'(\[package\][^\[]*?version = ")([^"]+)(")', s, re.S)
assert m, 'could not find [package] version in Cargo.toml'
if m.group(2) != v:
    s = s[:m.start(2)] + v + s[m.end(2):]
    open(p, 'w').write(s)
    print(f'bumped {m.group(2)} -> {v}')
else:
    print(f'already at {v}')
PY
cargo check --manifest-path src-tauri/Cargo.toml --quiet

# 2. Land the bump on main via PR (branch protection blocks direct pushes).
git fetch origin main --quiet
git checkout -B "bump-v$VERSION" origin/main >/dev/null
git add src-tauri/Cargo.toml src-tauri/Cargo.lock src-tauri/tauri.conf.json scripts/release.sh 2>/dev/null || true
if ! git diff --cached --quiet; then
  git commit -m "Bump version to $VERSION"
fi
git push -u origin "bump-v$VERSION"
if ! gh pr view "bump-v$VERSION" --json number >/dev/null 2>&1; then
  gh pr create --title "Bump version to $VERSION" --body "Version bump for the $TAG release." --base main
fi
gh pr merge "bump-v$VERSION" --merge --delete-branch || {
  echo "error: auto-merge failed — merge the PR manually, then re-run this script" >&2; exit 1; }
git checkout main >/dev/null
git pull --ff-only

# 3. Tag the merge commit. Force-moving is only safe while no release exists for it.
if gh release view "$TAG" >/dev/null 2>&1; then
  echo "error: a GitHub release for $TAG already exists — published tags are immutable. Pick a new version." >&2
  exit 1
fi
git tag -f "$TAG" >/dev/null
git push -f origin "$TAG"

# 4. Build. The versioned filename is the proof the bump propagated.
npm run package
dmg="src-tauri/target/release/bundle/dmg/CalendarWeaveR_${VERSION}_aarch64.dmg"
[[ -f "$dmg" ]] || { echo "error: expected $dmg — bump did not propagate into the build" >&2; exit 1; }

# 5. Release.
gh release create "$TAG" \
  src-tauri/target/release/bundle/dmg/CalendarWeaveR_aarch64.dmg \
  "$dmg" \
  --title "$TAG" \
  --generate-notes

# 6. Verify the evergreen download link resolves to the asset.
code=$(curl -sIL -o /dev/null -w '%{http_code}' "https://github.com/francoisharmse/CalendarWeaveR/releases/latest/download/CalendarWeaveR_aarch64.dmg")
[[ "$code" == 200 ]] && echo "release $TAG live — download link verified (200)" \
  || { echo "warning: download link returned $code — check release assets" >&2; exit 1; }
