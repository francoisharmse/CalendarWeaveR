# CalendarWeaveR architecture

Rust/Tauri v2 rewrite of the original Python CalWeave app (a separate, private repository used as a read-only reference).
Single macOS app process: menu-bar tray + on-demand dashboard window. No localhost HTTP server — typed Tauri
IPC replaces the Python `/api/*` routes. No Python anywhere.

## Data flow (unchanged from Python)

```
apple calendars ──EventKit──┐
web calendars ──AX scrape───┼──> normalized Blocks ──> cache (per source) ──> agenda merge ──> UI
ics feeds ──https download──┘         (start,end,status only; titles never stored)
```

- Only time windows, label, color, busy/tentative status are ever kept. Event titles/notes/attendees are
  discarded at parse time and never touch disk (hard privacy invariant — keep it).
- Reading (refresh) and display (agenda build) are separate phases. The dashboard and tray always read
  from cache/EventKit; only `refresh` touches browsers and the network.

## Crate layout (`src-tauri/`)

```
src/
  main.rs            dev-shell   tauri builder, plugin setup, tray setup, single-instance
  commands.rs        dev-shell   #[tauri::command] wrappers, thin — delegate to core/macos
  state.rs           dev-shell   AppState: config path, refresh lock, last-refresh report, wake Notify
  tray.rs            dev-shell   tray icon menu, title ticker, menu actions
  core/              dev-core    pure Rust, no macOS deps, fully unit-testable
    config.rs                    Config/Source model, YAML load/save/validate, legacy migration parse
    model.rs                     Event, Agenda, Block, finalize() dedupe/overlap, day/range bounds
    agenda.rs                    build_agenda() merge across sources, notices, missing-day logic
    ics.rs                       ICS parse + recurrence expansion + cache read/write
    webcache.rs                  web cache read/write, blocks_in_range, month_grid_days
    outllabels.rs                Outlook Web accessibility label parsing (regexes, EN+NL)
    atomic.rs                    atomic file writes (mkstemp+rename, 0o600)
  macos/             dev-macos   all objc2/FFI, thin wrappers returning core types
    eventkit.rs                  EKEventStore access, list_calendars, fetch events, refresh_sources
    axreader.rs                  AX tree scan of browser windows -> core::outllabels parsing
    browser.rs                   browser profiles (Local State json), open window, window listing glue
    perms.rs                     AX trust check/prompt, calendar auth status, open settings panes
    loginitem.rs                 SMAppService login item, launchd legacy cleanup
    migrate.rs                   one-time import of CalendarAgenda data dir
frontend/            dev-shell   adapted dashboard.html/help.html + JS invoking IPC
```

Ownership mirrors WORKPLAN.md; `core` must compile and test on its own (`cargo test` without a macOS
GUI session), `macos` is cfg-gated to `target_os = "macos"` (the whole app is macOS-only, but core tests
must not link objc2).

## Key design decisions

### EventKit (`macos/eventkit.rs`)
- `objc2-event-kit`. One `EKEventStore` per app (created lazily, cached in state — Python created one per
  call; a long-lived store is the correct Apple pattern).
- Authorization: check `authorizationStatusForEntityType:`; if `.notDetermined` call
  `requestFullAccessToEventsWithCompletion:` (macOS 14+ API; deployment target 13 needs the older
  `requestAccessToEntityType:` fallback — decide by availability check). Write-only access must produce
  the same guidance error as Python ("switch to Full Access").
- Use one process-lifetime `EKEventStore`, serialized behind a mutex. Creating a new store for each
  refresh/query opens a new `calaccessd` connection; after enough refreshes macOS refuses further
  connections and Apple calendars disappear until restart.
- Queries: build `predicateForEventsWithStartDate:endDate:calendars:` restricted to matched calendars.
  EventKit expands recurrences itself — do not implement recurrence for apple sources.
- Skip: all-day events, status cancelled, `skip_free` + availability free, `skip_declined` + current-user
  participant status declined. Tentative = availability tentative.
- `refreshSourcesIfNecessary` at the start of each refresh cycle.
- **Drop the AppleScript backend** (it was a pyobjc-missing fallback; meaningless in a native app). Keep
  accepting `backend:` in config for migration but ignore it.
- EventKit callbacks arrive on background threads; marshal with a `block2` completion + channel.

### Accessibility / Outlook Web reader (`macos/axreader.rs` + `core/outllabels.rs`)
- Split: **all parsing is pure Rust in `core/outllabels.rs`** (port the regexes verbatim: EVENT_RE,
  EVENT_RE2, MONTH_YEAR_RE, STATUS_RE, CANCELLED_RE, HEADER_RE, EN+NL months/days) so the tricky part is
  unit-tested with fixtures copied from real labels. `macos/axreader.rs` only walks the AX tree.
- AX access via `objc2-application-services` + `objc2-app-kit` (NSWorkspace for running apps by bundle id).
  Steps per browser app: `AXIsProcessTrustedWithOptions` (prompt key), `AXUIElementCreateApplication`,
  `AXUIElementSetMessagingTimeout` 3s, set `AXManualAccessibility` = true (Chromium requirement — without
  it the web AX tree is never built), iterate `AXWindows` skipping minimized, DFS over `AXChildren`
  (budget: 60k elements / 20s per window), collect `AXDescription`/`AXTitle`/`AXValue` of AXButton,
  AXStaticText, AXHeading.
- Keep Python quirks that are load-bearing: first scan may return empty right after enabling
  AXManualAccessibility (retry once after 1.5s); month-grid day expansion only for `(year,month)` headings
  that intersect actually-seen days; day headers carry no year → nearest-year resolution.
- Cache format: identical JSON to Python (`web/<key>.json`, version 1, per-day `read_at` + blocks,
  keep 45 days, `last_error` object) so migration is a file copy.
- `browser_profiles` reads the Chromium `Local State` json — pure Rust, lives in core or macos/browser.rs.
- Manual dashboard refreshes pass the visible week/month to `axreader.rs`. Before scraping, the reader
  raises the matching calendar window and synchronizes Outlook Web. View selection uses the documented
  Shift+Alt+2/3/4 shortcuts; previous/next period navigation uses Outlook's own accessibility-exposed
  toolbar buttons because keyboard shortcuts are ignored unless the web page already has focus. The
  button click is bounded to the raised calendar window, is used only for this explicit manual refresh,
  and restores the pointer afterwards; Shift+Arrow remains the fallback. Automatic background refreshes
  do not pass a target and therefore never raise, click, or type into the browser. The resulting view is
  verified through the Outlook URL exposed transiently in AX metadata, falling back to visible-date shape
  when no URL is exposed. Month headings are accepted in both `December 2026` and Outlook's year-first
  `2026 December, select to change the month` forms so month positions can be measured reliably.

### ICS (`core/ics.rs`)
- Download with `reqwest` (blocking or tokio, your choice — the refresh worker is a dedicated thread so
  blocking is fine; 30s timeout, `webcal://` → `https://`, 50MB cap, custom UA).
- Parse with the `icalendar` crate; expand recurrences ourselves in a window of **today-31d .. today+180d**
  (same as Python). Expansion needs: RRULE (`rrule` crate — verify it handles the RRULE value syntax,
  it expects `DTSTART`+`RRULE` in one string), EXDATE/RDATE, EXRULE (rare), and overridden instances via
  RECURRENCE-ID. **This is the highest-risk dependency mismatch** — `recurring_ical_events` does a lot.
  Validate early with feeds containing EXDATE and RECURRENCE-ID; if `rrule` proves insufficient, write a
  small expander for FREQ=DAILY/WEEKLY/MONTHLY/YEARLY + COUNT/UNTIL/INTERVAL/BYDAY ourselves (the 90% case)
  and document the limitation.
- Floating (naive) times = local time. STATUS:CANCELLED skipped; busy/tentative/free from
  STATUS + TRANSP + X-MICROSOFT-CDO-BUSYSTATUS exactly as Python. All-day events (DATE-valued DTSTART) skipped.
- Cache format identical to Python (`ics/<key>.json`, blocks list, `fetched_at`, `last_error`) — copyable.

### Config (`core/config.rs`)
- Keep YAML (`serde_yaml`) with the exact same keys as Python `config.yaml` so migrated configs are
  drop-in. Validation rules ported 1:1 (color regex, label uniqueness per type, numeric ranges,
  https-only web urls, `webcal`/`https` for ics).
- Legacy v0 `outlook_web` key upgrade: port it.
- Keys dropped in Rust: `port` (no server), `backend` (always EventKit). Parse-and-ignore so old configs
  don't error; omit when saving. Document in the UI config editor.
- Save semantics: validate before touching disk, backup to `config.yaml.bak`, atomic write 0o600,
  comments not kept — same as Python.
- Live in `~/Library/Application Support/CalendarWeaveR/config.yaml`; first run seeds from a bundled
  `config.example.yaml` (Tauri resource).

### Data directory + migration
```
~/Library/Application Support/CalendarWeaveR/
  config.yaml            (0600)
  web/<source-key>.json  (0600)   per-day blocks cache
  ics/<source-key>.json  (0600)   downloaded feed blocks
  .ax_prompted                    AX prompt rate-limit marker (24h)
  migration.json                  {"migrated_from": "...", "at": "..."} once done
```
`macos/migrate.rs`: on first run (no `migration.json`), if `~/Library/Application Support/CalendarAgenda`
exists: copy `config.yaml` (renaming nothing — same format), copy `web/*.json` and `ics/*.json` caches.
**Read-only on the old dir, never write.** Source keys are derived from labels/types and therefore stable
across the copy. If the user already has a CalendarWeaveR config, migration is skipped but can be
re-triggered from the UI (`import_legacy_config` command). Never delete or modify the old data.

### Tray + background refresh lifecycle (`tray.rs`, `state.rs`)
Single process, `LSUIElement` (no Dock icon). Threads:
1. **Refresh worker** (std thread): loop — `refresh_all(allow_open=false)`, then wait on a
   `tokio::sync::Notify`/condvar with timeout `refresh_minutes` (re-read config each cycle; min 60s for
   the tray ticker, refresh interval default 15min). Config save and manual Refresh both signal the wake.
2. **Tray ticker** (tauri timer on main event loop or small thread, 30s): recompute tray title from the
   cached agenda (no I/O beyond cache reads; EventKit fetch for *today* is cheap and live — same as Python).
3. **Dashboard window**: created on demand (`Open week view`, tray click), reused if open, destroyed on
   close. Frontend pulls data via IPC; no push needed except emitting `agenda-changed` after a refresh
   completes so an open dashboard reloads.

Tray title logic port: `⚠` overlap warning, `◌` stale notices, `● LABEL → HH:MM` current, `HH:MM LABEL`
next, `free` otherwise. Tray menu: today's events, notices, Refresh now (allow_open=true only from
this explicit user action — background refresh never opens browser windows), Open week view,
Calendars…, Help, Open at login toggle, Quit.

Refresh serialization: one mutex serializes refresh work. A manual refresh waits for any background
refresh instead of being dropped, so its week/month browser navigation still runs. The AX prompt rate limiting marker (`.ax_prompted`, 24h) is ported.

### Errors/notices philosophy
Never crash the tray on a source failure: per-source `last_error` in cache, surfaced as notices in the
agenda payload and menu, same strings as Python where practical.

## Reuse of the HTML/JS dashboard
`dashboard.html`/`help.html` are transport-agnostic except the `api()` helper. Copy them into `frontend/`
and replace `api()` with `invoke()` calls per `docs/IPC.md`. **Keep all JSON field names identical** so
the week-rendering, overlap display, and calendar dialog code are reused unchanged. The CSP from server.py
should be mirrored in `tauri.conf.json`.

## Testing
- `core`: port the Python test expectations for label parsing (fixtures EN+NL), finalize/overlap logic,
  config validation, ICS expansion (fixed clocks via injected `today`), migration parsing.
- `macos`: compile-gated; manual verification checklist in PACKAGING.md (TCC prompts, AX scan on a real
  Outlook tab).
