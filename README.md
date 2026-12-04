# CalendarWeaveR

## Download

**[Download the latest release (macOS DMG)](https://github.com/francoisharmse/CalendarWeaveR/releases/latest)**

Open the DMG and drag CalendarWeaveR to your Applications folder. On first launch the app will ask
for Calendar access; Accessibility access is needed for web-based calendar sources.

Rust/Tauri v2 macOS rewrite of the local-only CalWeave agenda. The shell is a single `LSUIElement`
menu-bar app process with an on-demand dashboard window. There is no Python runtime and no localhost
HTTP server; the dashboard uses typed Tauri IPC.

## Develop

```sh
npm install        # installs the pinned local Tauri CLI (no global tools)
npm run dev        # or: cargo tauri dev, if cargo-tauri is already installed
```

Useful direct checks:

```sh
cargo check --manifest-path src-tauri/Cargo.toml
bash -n scripts/dev-sign.sh scripts/package-dmg.sh
```

Runtime data lives only in `~/Library/Application Support/CalendarWeaveR`. The legacy
`CalendarAgenda` directory is read/import-only and must never be modified.

## Package a DMG

```sh
npm run package    # equivalent: bash scripts/package-dmg.sh
```

The bundle identifier is fixed as `com.github.francoisharmse.calendarweaver`; do not change it.
For release distribution, provide a `Developer ID Application` identity in the login keychain (or
`APPLE_SIGNING_IDENTITY`) and set `APPLE_ID`, `APPLE_PASSWORD` (app-specific password), and
`APPLE_TEAM_ID` for notarization. The package script then builds, signs, notarizes, staples, and
checks the DMG.

### Local-development signing and TCC

A DMG alone does not preserve macOS Calendar or Accessibility grants. Those grants survive updates
only when the bundle ID and signing identity/designated requirement are stable. Ad-hoc builds are
cdhash-bound, so macOS may treat every rebuild as a different app.

For development without a Developer ID certificate:

```sh
scripts/dev-sign.sh ensure
npm run package
```

`dev-sign.sh` creates a one-time self-signed code-signing certificate named `CalendarWeaveR Dev` in
the login keychain. `package-dmg.sh` automatically uses it when no Developer ID identity exists, so
rebuilds signed by that same certificate keep a stable TCC identity. If macOS still drops a grant,
re-enable Calendar and Accessibility/Device Control access once in System Settings. Never disable
Gatekeeper as a workaround.

See `docs/PACKAGING.md` for the release verification checklist.
