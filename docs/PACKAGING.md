# CalendarWeaveR packaging: signing, DMG, and TCC permission identity

## The core problem

macOS TCC grants (Calendar access, Accessibility) are bound to the app's **designated requirement**,
which in practice resolves to:
- for properly signed apps: bundle identifier + signing certificate identity (stable across versions), or
- for ad-hoc signed apps: the **cdhash of the exact binary** — which changes on every rebuild.

**A DMG by itself preserves nothing.** It is only a distribution container. Permissions survive an update
only when the bundle identifier is constant AND the signing identity is stable. The Python app hit exactly
this wall and worked around it with byte-deterministic ad-hoc bundles and version-pinned Info.plist
(`BUNDLE_VERSION = "0.0.0"`); that workaround is fragile and unnecessary once real signing exists.

## Required identity decisions (do these once, never change)

| Item | Value | Rule |
|---|---|---|
| Bundle identifier | `com.github.francoisharmse.calendarweaver` (confirmed by coordinator) | never changes, ever |
| CFBundleExecutable / product name | `CalendarWeaveR` | stable |
| Info.plist keys | `NSCalendarsFullAccessUsageDescription`, `NSCalendarsUsageDescription` (both needed; macOS picks per-version), `LSUIElement = true` | usage strings must exist or the calendar prompt never appears |
| Signing (release) | **Developer ID Application** certificate + notarization + stapled ticket | the only path where upgrades reliably keep TCC grants |
| Signing (dev) | stable self-signed `CalendarWeaveR Dev` certificate | documented fallback, see below; ad-hoc remains the last-resort path |

Tauri's `tauri.conf.json` pins the identifier; `tauri build` produces `.app` + `.dmg`. Version numbers in
Info.plist may change freely **when signed with a stable Developer ID identity** — the constant-version
hack from the Python app is only needed for ad-hoc builds.

## Release path (when an Apple Developer account exists)

1. Sign: `Developer ID Application: <Name> (<TeamID>)` — set in tauri bundle config / `APPLE_SIGNING_IDENTITY`.
2. Include hardened runtime (required for notarization) and the calendar entitlement
   `com.apple.security.personal-information.calendars`. On current macOS versions, hardened-runtime
   builds otherwise fail before TCC can even show the Calendar prompt. AX trust remains user-granted;
   do not invent an Accessibility entitlement.
3. Notarize the `.app` inside the DMG: `xcrun notarytool submit` + `xcrun stapler staple`.
4. Distribute the DMG. TCC identity = `identifier "com.github.francoisharmse.calendarweaver" + certificate leaf teamid` —
   stable across all future versions signed by the same cert. Upgrades replace the .app in place and
   permissions carry over.
5. Auto-update (optional, later): Tauri updater signs with its own key; the updater preserves the same
   bundle id + signature identity, so TCC survives. Defer to a later milestone.

## Local-development fallback (no Developer ID)

Documented in the README, because contributors will hit this:

- `tauri dev` / ad-hoc builds produce a new cdhash per build → macOS treats each build as a new app →
  Calendar + Accessibility grants must be re-approved after most rebuilds.
- Mitigations, in order of usefulness:
  1. Use a stable self-signed certificate (`codesign --sign "CalendarWeaveR Dev"` created once in Keychain).
     The designated requirement then ties TCC to that cert identity rather than the cdhash. Grants survive
     rebuilds as long as the same cert signs them. **This is the recommended dev setup** — script it in
     `scripts/dev-sign.sh` and document the one-time cert creation.
  2. Keep the build deterministic if you must stay ad-hoc (constant version strings help a little, but
     any code change still breaks it — barely worth it).
  3. Worst case: re-toggle the two switches in System Settings after rebuilding.
- Never tell users to disable Gatekeeper or strip quarantine beyond the standard "right-click open" for
  unsigned local builds.

## TCC permission inventory (what the app needs and when)

| Permission | Needed for | Prompt trigger | Notes |
|---|---|---|---|
| Calendar (Full Access) | apple sources, `--list-calendars` equivalent | first EventKit store access / `request_calendar_access` IPC | write-only access is insufficient — detect and guide the user |
| Accessibility (macOS 27.0–27.2: "Device Control and Data Access") | web sources (AX scrape) | `AXIsProcessTrustedWithOptions` with prompt key, at most once/24h in background (`.ax_prompted` marker) | user must manually toggle; open the pane via `open_permission_settings` |
| Network | ics downloads | none (no sandbox) | if sandboxing is ever enabled, needs `com.apple.security.network.client` |

Because the app is a real signed bundle (not a shell-script launcher like the Python app), it is itself
the TCC-responsible process — simpler than the Python situation. Helper behavior to preserve: the app must
appear once in each TCC list and keep its identity there.

## Login item

Use **SMAppService** (`SMAppService.mainApp` / login item registration, macOS 13+) instead of the Python
launchd plist: it is the modern sanctioned mechanism for .app login items, shows up properly in System
Settings > Login Items, and needs no plist file management. Implementation in `macos/loginitem.rs` via
objc2 ServiceManagement FFI (no crate wraps it well yet — verify; `objc2-service-management` exists in
the objc2 ecosystem). Toggle wired to the tray "Open at login" item. The app is a single persistent
process, so no KeepAlive/crash-restart machinery is required; if crash-resilience is later wanted,
registering as a launchd agent *in addition* is the fallback — do not run both.

## Distribution layout

```
CalendarWeaveR.dmg          # notarized, stapled; drag-to-/Applications
  CalendarWeaveR.app
    Contents/MacOS/CalendarWeaveR
    Contents/Resources/  (icon, config.example.yaml, frontend assets)
    Contents/Info.plist  (LSUIElement, usage descriptions, stable bundle id)
```

## Migration note

The old Python app holds its own TCC grants under `local.calendar-agenda`. Those cannot transfer — the
new bundle id starts fresh and will re-prompt once. The first-run experience should therefore:
1. detect the legacy install (`~/Library/Application Support/CalendarAgenda`),
2. import config + caches (see ARCHITECTURE.md),
3. proactively trigger the calendar prompt and show the Accessibility guidance so the user lands in a
   working state in one pass.

## Verification checklist (manual, per release)

- [ ] Fresh install on a clean account: calendar prompt appears with the usage description text.
- [ ] Accessibility: app appears in the pane, scrape works after enabling.
- [ ] Upgrade in place (same cert): both grants survive — no re-prompt.
- [ ] DMG opens unsigned-warning-free (`spctl -a -vv` passes, notarization stapled).
- [ ] Login item toggles correctly in System Settings.
- [ ] `codesign -dv` shows stable TeamID/bundle id across two consecutive builds.
