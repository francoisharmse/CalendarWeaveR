# Security policy

## Reporting a vulnerability

CalendarWeaveR reads your macOS calendars and browser-rendered web calendars, so security and
privacy matter. If you find a vulnerability — especially anything that could expose calendar
data, abuse the Accessibility permission, or inject content into the dashboard — please report
it privately:

- **Email:** francois.harmse@gmail.com
- Or use GitHub's [private vulnerability reporting](../../security/advisories/new) on this repository.

Please do not open a public issue for security-sensitive reports. You can expect an
acknowledgement within a few days.

## Scope notes

- The app is local-only: there is no telemetry, account system, or cloud backend.
- The dashboard webview loads only bundled local content; the only network access is fetching
  ICS/webcal URLs that you configure yourself.
- `scripts/dev-sign.sh` creates a self-signed, development-only signing certificate in your own
  keychain. It is intentionally not a distribution identity; see the comments in that script and
  `docs/PACKAGING.md`.
- Release builds are signed with a Developer ID certificate and notarized by Apple.

## Supported versions

Only the latest release is supported with security fixes.
