import assert from "node:assert/strict";
import test from "node:test";
import { nextStep } from "../src/setup.ts";
import { historyPage } from "../src/historyPage.ts";

const ready = { signed_in: true, accessibility_trusted: true, listener_running: true };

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
  const pinned = new Set(["e"]);
  const previous = historyPage([c, d, e, f], 3, null, pinned);
  assert.deepEqual(previous, [c, d, e]);
  const updated = { ...d, selected: 0 };
  assert.deepEqual(historyPage([a, b, c, updated], 3, previous, new Set()), [a, b, c]);
  const current = historyPage([a, b, c, updated], 3, previous, pinned);
  assert.deepEqual(current, [a, b, c, updated, e]);
  assert.deepEqual(historyPage([a, b, c, updated, e, f], 5, current, pinned), current);
  assert.deepEqual(historyPage([a, b], 5, current, pinned), [a, b]);
});
