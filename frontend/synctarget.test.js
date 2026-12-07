import { test } from "node:test";
import assert from "node:assert/strict";
import { refreshSyncTarget } from "./synctarget.js";

// FRA-5: a manual refresh must always target the month containing the
// currently displayed date, regardless of which dashboard view is open.

test("week view targets the month containing the displayed week", () => {
  const weekStart = new Date(2026, 11, 7); // Monday Dec 7 2026
  const target = refreshSyncTarget("week", weekStart);
  assert.equal(target.sync_view, "month");
  assert.equal(target.sync_date, "2026-12-01");
});

test("month view targets its own month", () => {
  const monthCursor = new Date(2027, 0, 1); // January 2027
  const target = refreshSyncTarget("month", monthCursor);
  assert.equal(target.sync_view, "month");
  assert.equal(target.sync_date, "2027-01-01");
});

test("a week spanning two months targets the month of the week's Monday", () => {
  const weekStart = new Date(2026, 10, 30); // Mon Nov 30 — week spans Nov/Dec
  const target = refreshSyncTarget("week", weekStart);
  assert.equal(target.sync_view, "month");
  assert.equal(target.sync_date, "2026-11-01");
});

test("never emits a week or workweek sync view", () => {
  for (const view of ["week", "month"]) {
    const target = refreshSyncTarget(view, new Date(2026, 5, 15));
    assert.equal(target.sync_view, "month");
  }
});

test("crosses year boundaries correctly", () => {
  const weekStart = new Date(2026, 0, 1); // January 2026
  const target = refreshSyncTarget("week", weekStart);
  assert.equal(target.sync_date, "2026-01-01");
});
