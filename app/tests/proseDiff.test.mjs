import assert from "node:assert/strict";
import test from "node:test";
import { markMath, proseDiff } from "../src/proseDiff.ts";

function compare(before, after) {
  const parts = proseDiff(before, after);
  assert.equal(parts.filter(p => !p.added).map(p => p.value).join(""), before);
  assert.equal(parts.filter(p => !p.removed).map(p => p.value).join(""), after);
  return parts;
}

test("a phrase reads as one replacement", () => {
  const parts = compare("We need to discuss the plan tomorrow.", "We should review the strategy tomorrow.");
  assert.deepEqual(parts.map(p => p.value), ["We ", "need to discuss the plan", "should review the strategy", " tomorrow."]);
});

test("only changed words are marked inside Markdown", () => {
  const parts = compare("## Launch\n- **50** customers in June. Check every Friday.",
    "## Launch\n- **100** customers in July. Check every day.");
  assert.deepEqual(parts.filter(p => p.removed).map(p => p.value), ["50", "June", "Friday"]);
  assert.deepEqual(parts.filter(p => p.added).map(p => p.value), ["100", "July", "day"]);
});

test("a rewritten sentence stays separate from unchanged neighbors", () => {
  const parts = compare("Keep this. The event starts at noon. Keep this.",
    "Keep this. Please call me after dinner. Keep this.");
  assert.deepEqual(parts.filter(p => p.rewrite).map(p => p.value),
    ["The event starts at noon. ", "Please call me after dinner. "]);
});

test("whitespace, punctuation, Unicode, new lines and large rewrites remain lossless", () => {
  compare("**Hello** 👋\r\n- café  茶", "Hello 👋!\n- café 茶");
  compare("One. Three.", "One. Two. Three.");
  compare("x ".repeat(10000), "y ".repeat(10000));
  compare("", "New.");
  compare("Gone.", "");
});

test("Math Mode answers are marked inside larger additions", () => {
  const before = "Total is two plus two and teh rest.";
  const after = "Total is 2 + 2 = 4 and the rest.";
  const start = after.indexOf("4");
  const parts = markMath(compare(before, after), [[start, start + 1]]);
  assert.equal(parts.filter(p => !p.removed).map(p => p.value).join(""), after);
  assert.deepEqual(parts.filter(p => p.math).map(p => p.value), ["4"]);
  assert.ok(parts.some(p => p.added && !p.math));
  assert.ok(parts.every(p => !p.math || p.added));
});

test("Math ranges use UTF-16 offsets and ignore unchanged text", () => {
  const before = "😀 x² is";
  const after = "😀 x² is 4";
  const start = after.indexOf("4");
  const parts = markMath(compare(before, after), [[0, 3], [start, start + 1]]);
  assert.deepEqual(parts.filter(p => p.math).map(p => p.value), ["4"]);
  assert.deepEqual(markMath(parts, []), parts);
});
