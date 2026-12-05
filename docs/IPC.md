# CalendarWeaveR Tauri IPC contract

Exact command names, argument types and return types. Implemented in `src-tauri/src/commands.rs` as thin
`#[tauri::command]` wrappers delegating into `core`/`macos`. All types serialize with `serde`; field names
are camelCase in Rust but **serialized snake_case** (`#[serde(rename_all = "snake_case")]` where needed) to
match the Python JSON shapes the reused dashboard already consumes. Where the dashboard expects exact key
names, those names are normative (marked *dashboard-exact*).

All datetimes are ISO-8601 local time with offset (Python `isoformat` style), dates are `YYYY-MM-DD`.
Errors are returned as `Err(String)` with the user-facing message (Tauri serializes to a rejected promise).

## Commands

### get_week
Replaces `GET /api/week`.
```
args:   { start?: string /*date, default: monday of this week*/, days?: number /*1..=42, default 7*/ }
return: WeekPayload
```
```jsonc
WeekPayload {            // dashboard-exact: same shape as Python agenda.to_json() + extras
  start: string,         // date
  days: number,
  generated: string,     // datetime
  events: WeekEvent[],
  notices: string[],
  sources: SourceStatus[],
  missing: { [date: string]: string[] },   // date -> labels with no data
  settings: { day_start_hour: number, day_end_hour: number, refresh_minutes: number },
  last_refresh: LastRefresh | {}
}
WeekEvent {
  start: string, end: string,      // datetimes, minutes precision
  label: string, color: string,    // "#RRGGBB"
  source: string,                  // source key e.g. "web-client"
  tentative: boolean, overlap: boolean, overlaps_with: string[]
}
SourceStatus { key, label, type /*apple|web|ics*/, color, enabled: boolean, status: string }
LastRefresh { at: string /*datetime*/, results: RefreshResult[] }
```

### refresh
Replaces `POST /api/refresh`. Runs async on the refresh worker; resolves when done.
```
args:   {
  open_missing?: boolean,       // default false
  sync_view?: "workweek"|"week"|"month",
  sync_date?: string            // YYYY-MM-DD; required with sync_view
}
return: { results: RefreshResult[] }
RefreshResult { label: string, type: "web"|"ics", ok: boolean, message: string }
```
When the dashboard invokes a manual refresh it passes the currently displayed `sync_view`/`sync_date`.
For web sources the app first raises the matching Outlook Web window, selects the matching view with
Outlook Web's documented Shift+Alt+2/3/4 shortcuts, moves to the requested period by pressing Outlook's
accessibility-exposed previous/next toolbar buttons (Shift+Arrow is only a fallback), verifies the
resulting view/date through accessibility metadata, and only then scrapes the calendar. The toolbar click
is bounded to the raised calendar window and restores the pointer. Automatic background refreshes omit
the sync arguments and never perform this navigation, click, or focus change.

Side effect: emits app event `agenda-changed` (no payload) so an open dashboard reloads. Concurrent calls
are serialized: a manual refresh waits for any background refresh instead of being dropped, so its
week/month navigation still runs.

### get_config
Replaces `GET /api/config`.
```
args:   {}
return: {
  config: ConfigDict,          // exact shape of the YAML file as a JS object (calendars[], refresh_minutes, ...)
  types: ["apple","web","ics"],
  browsers: { edge: "Microsoft Edge", chrome: "Google Chrome", brave: "Brave Browser" },
  default_outlook_url: "https://outlook.office.com/calendar/view/workweek",
  config_path: string
}
```

### save_config
Replaces `POST /api/config`. Validates first; on validation failure returns Err with the same message style
as Python (`"calendar #2: needs a label"` etc). Writes backup + atomic file, wakes the refresh worker.
```
args:   { config: ConfigDict }
return: { ok: true, config: ConfigDict }     // normalized as written; no restart_needed (no server port)
```

### list_apple_calendars
Replaces `GET /api/apple-calendars`. May prompt the macOS calendar permission on first call.
```
args:   {}
return: { calendars: AppleCalendarInfo[] }
AppleCalendarInfo { title, account, type, id }   // type: local|exchange|caldav|mobileme|subscribed|birthdays
```

### list_browser_windows
Replaces `GET /api/browser-windows`.
```
args:   { browser?: string /*"edge"|"chrome"|"brave", default "edge"*/ }
return: { windows: { title: string, days: number, events: number }[], error?: string }
```

### list_browser_profiles
Replaces `GET /api/browser-profiles`.
```
args:   { browser?: string /*default "edge"*/ }
return: { profiles: { dir: string, name: string, email: string }[] }
```

### get_permission_status  (new — no Python equivalent; the UI needs it without side effects)
```
args:   {}
return: {
  calendar: "full"|"write_only"|"denied"|"restricted"|"not_determined",
  accessibility: boolean,
  accessibility_pane: string     // "Accessibility" or "Device Control and Data Access" (macOS 27.0–27.2)
}
```

### request_calendar_access  (new)
Triggers the macOS full-access prompt if not yet determined. Returns the resulting status string
(same enum as above).

### open_permission_settings  (new)
```
args:   { pane: "calendar"|"accessibility" }
return: null    // opens the right System Settings pane via x-apple.systempreferences URL
```

### get_migration_status / import_legacy_data  (new)
```
get_migration_status() -> {
  legacy_present: boolean,       // ~/Library/Application Support/CalendarAgenda exists
  migrated: boolean,             // migration.json exists here
  legacy_summary?: { calendars: number, web_caches: number, ics_caches: number }
}
import_legacy_data() -> { copied_config: boolean, copied_web: number, copied_ics: number }
```
`import_legacy_data` refuses to overwrite an existing non-trivial config unless
`args: { overwrite?: boolean }` is true. Read-only against the legacy directory.

### open_week_view / open_help  (shell helpers for tray menu; may be invoked from frontend links too)
```
open_week_view(section?: "calendars"|"add"|null) -> null   // creates/focuses the window, sets hash
open_help() -> null                                        // help window or tab
fit_calendar_window(width: number, height: number) -> null // raises min size and grows window when needed
```

## Events (Rust → frontend)
- `agenda-changed` — fired after any completed refresh or config save; dashboard should refetch `get_week`.
- `refresh-started` / `refresh-finished` — for spinner state.

## Transport adapter for the reused dashboard
`dashboard.html`'s `api(path, body)` helper is replaced by a small dispatcher:
```
/api/week?start&days        -> invoke('get_week', {start, days})
/api/refresh                -> invoke('refresh', {open_missing})
/api/config GET/POST        -> invoke('get_config') / invoke('save_config', {config})
/api/apple-calendars        -> invoke('list_apple_calendars')
/api/browser-profiles       -> invoke('list_browser_profiles', {browser})
/api/browser-windows        -> invoke('list_browser_windows', {browser})
```
No token, no Host checking, no server — Tauri's webview isolation replaces the token mechanism. The token
`<meta>` tag and re-auth fallback code are deleted from the HTML.
