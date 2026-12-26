import assert from "node:assert/strict";
import test from "node:test";
import { nextStep, requestedPage } from "../src/setup.ts";
import { historyPage, missingSelections } from "../src/historyPage.ts";

const ready = { signed_in: true, accessibility_trusted: true, listener_running: true };

test("opening Duma for sign-in preserves guidance while explicit Settings still opens", () => {
  assert.equal(requestedPage(null, "history"), null);
  assert.equal(requestedPage(null, "settings"), "settings");
  assert.equal(requestedPage("settings", "history"), "history");
  assert.equal(requestedPage("history", "settings"), "settings");
});

test("setup only requests the next missing requirement", () => {
  const fresh = { signed_in: false, accessibility_trusted: false, listener_running: false };
  assert.equal(nextStep(fresh, true, null), "sign-in");
  const signedIn = { ...fresh, signed_in: true };
  assert.equal(nextStep(signedIn, true, null), "loading");
  assert.equal(nextStep(signedIn, true, false), "microphone");
  assert.equal(nextStep(signedIn, true, true), "accessibility");
  assert.equal(nextStep({ ...ready, listener_running: false }, true, true), "shortcuts");
  assert.equal(nextStep(ready, true, true), "ready");
});

test("Windows skips Accessibility and optional shortcut choices do not restart setup", () => {
  const windows = { ...ready, accessibility_trusted: false };
  assert.equal(nextStep(windows, false, true), "ready");
  assert.equal(nextStep({ ...windows, listener_running: false }, false, true), "shortcuts");
  assert.equal(nextStep({ ...ready, missing_shortcuts: ["dictate"] }, true, true), "ready");
});

test("a burst of results keeps older open rows mounted, including the page boundary", () => {
  const [a, b, c, d, e, f] = Array.from("abcdef", id => ({ id, started_at: "2026-01-01T00:00:00Z" }));
  const pinned = new Set(["d", "e"]);
  const previous = historyPage([c, d, e, f], 3, null, pinned);
  assert.deepEqual(previous, [c, d, e]);
  const updated = { ...d, selected: 0 };
  assert.deepEqual(historyPage([a, b, c, updated], 3, previous, new Set()), [a, b, c]);
  const current = historyPage([a, b, c, updated], 3, previous, pinned);
  assert.deepEqual(current, [a, b, c, updated, e]);
  assert.deepEqual(historyPage([a, b, c, updated, e, f], 5, current, pinned), current);
  assert.deepEqual(historyPage([a, b], 5, current, pinned), [a, b]);
});

test("a new missing selection changes the lookup even at the same page depth", () => {
  const a = { id: "a", action: "spell_check", original: null };
  const b = { ...a, id: "b" };
  const saved = { ...a, original: "saved" };
  const voice = { ...b, action: "dictate" };
  assert.equal(missingSelections([saved, voice]), "");
  assert.equal(missingSelections([a, voice]), "a");
  assert.equal(missingSelections([a, b]), "a,b");
  assert.equal(missingSelections([saved, b]), "b");
});

test("invalid dates do not displace valid rows or replace a pinned review", () => {
  const [a, b, c] = Array.from("abc", id => ({ id, started_at: "2026-01-01T00:00:00Z" }));
  const invalid = { ...c, started_at: "not a date" };
  const pinned = new Set(["c"]);
  const updated = { ...c, selected: 0 };
  assert.deepEqual(historyPage([invalid, a, b], 2, null, pinned), [a, b]);
  assert.deepEqual(historyPage([invalid, a, b], 2, [c], pinned), [a, b, c]);
  assert.deepEqual(historyPage([invalid, a, b, updated], 2, [c], pinned), [a, b, updated]);
  assert.deepEqual(historyPage([invalid, a, updated], 2, [c], pinned), [a, updated]);
  assert.deepEqual(historyPage([a, b, invalid], 2, [c], pinned), [a, b, c]);
  assert.deepEqual(historyPage([a, invalid], 2, [c], pinned), [a]);
  // A separate lookup can refresh a pinned row but never fill a regular slot.
  assert.deepEqual(historyPage([a, invalid, invalid], 2, [c], new Set(), updated), [a]);
  assert.deepEqual(historyPage([a, b, invalid], 2, [c], pinned, updated), [a, b, updated]);
  assert.deepEqual(historyPage([a, b, invalid], 2, [c], pinned, invalid), [a, b, c]);
});

test("only pinned reviews survive complete page displacement and repeated syncs", () => {
  const page = prefix => Array.from({ length: 101 }, (_, i) =>
    ({ id: prefix + i, started_at: "2026-01-01T00:00:00Z" }));
  const previous = page("old").slice(0, 100);
  const incoming = page("new");
  const pinned = new Set(["old99", "old0"]);
  const displaced = historyPage(incoming, 100, previous, pinned);
  assert.deepEqual(displaced, [...incoming.slice(0, 100), previous[0], previous[99]]);
  assert.deepEqual(historyPage(incoming, 100, displaced, pinned), displaced);

  const saved = { ...previous[99], selected: 0 };
  const refreshed = historyPage([...incoming, saved], 100, displaced, pinned);
  assert.equal(refreshed.at(-1), saved);
  pinned.delete("old0");
  assert.deepEqual(historyPage(incoming, 100, refreshed, pinned), [...incoming.slice(0, 100), saved]);
  pinned.clear();
  assert.deepEqual(historyPage(incoming, 100, refreshed, pinned), incoming.slice(0, 100));
});

test("reappearing pinned rows use fresh data once and a new profile starts empty", () => {
  const [old, a, b] = Array.from("oab", id => ({ id, started_at: "2026-01-01T00:00:00Z" }));
  const pinned = new Set(["o"]);
  const saved = { ...old, selected: 1 };
  assert.deepEqual(historyPage([saved, a, b], 2, [a, b, old], pinned), [saved, a]);
  assert.deepEqual(historyPage([], 2, [old], pinned), []);
  assert.deepEqual(historyPage([a, b], 1, null, pinned), [a]);
});
