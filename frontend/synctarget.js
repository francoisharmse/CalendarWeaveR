// Pure refresh-target logic for CalendarWeaveR (FRA-5).
// A manual refresh syncs the whole MONTH containing the currently displayed
// date in Outlook Web — never just the visible week — because one month
// navigation pass is faster and reads more events than week-by-week stepping.

// view: "week" | "month"; displayedStart: Date in the visible week, or the
// month cursor for the month view. Returns the IPC arguments for /api/refresh.
export function refreshSyncTarget(view, displayedStart) {
  var d = displayedStart;
  var monthAnchor = new Date(d.getFullYear(), d.getMonth(), 1);
  return { sync_view: "month", sync_date: isoDate(monthAnchor) };
}

function isoDate(d) {
  var pad = function (n) { return (n < 10 ? "0" : "") + n; };
  return d.getFullYear() + "-" + pad(d.getMonth() + 1) + "-" + pad(d.getDate());
}
