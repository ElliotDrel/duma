import assert from "node:assert/strict";
import test from "node:test";
import { canExpire, changeStack, completed, forVersion, reviewTarget, viewedVersion } from "../src/review.ts";

const spelling = { type: "secondary", run_id: "s", label: "Spelling pasted", working: false, level: "info" };
const dictation = { type: "done", run_id: "d", action: "Dictation", paste_outcome: "Unverified" };
const add = (stack, event) => changeStack(stack, { type: "result", result: completed(event) });

test("both completion orders keep independent feedback targets and hide text", () => {
  for (const [first, second] of [[spelling, dictation], [dictation, spelling]]) {
    const stack = add(add({ results: [] }, first), second);
    assert.deepEqual(stack.results.map(r => r.id), [first.run_id, second.run_id]);
    assert.deepEqual(add(stack, first), stack);
    assert.equal(completed({ ...second, run_id: null }), undefined);
  }
  assert.deepEqual(completed({ ...dictation, text: "private" }), { id: "d", label: "Dictation · Final · Paste sent" });
  assert.equal(completed(spelling).label, "Spelling pasted · Final");
  assert.equal(completed({ type: "listening" }), undefined);
});

test("hover pauses expiry and the pointer stays over the same result", () => {
  let stack = add({ results: [] }, spelling);
  stack = changeStack(stack, { type: "hover", id: "s" });
  stack = add(stack, dictation);
  assert.equal(stack.results.at(-1).id, "s");
  assert.equal(changeStack(stack, { type: "expire" }), stack);
  stack = changeStack(stack, { type: "leave" });
  assert.deepEqual(changeStack(stack, { type: "expire" }), { results: [] });
});

test("formatting choices pause expiry without replacing a result or its editor", () => {
  const result = add({ results: [] }, dictation);
  assert.equal(canExpire(result, false), true);
  assert.equal(canExpire(result, true), false);
  assert.equal(completed({ type: "formatting", run_id: "choice", open: true }), undefined);
  const note = changeStack(result, { type: "open", id: "d" });
  assert.equal(canExpire(note, true), false);
  assert.equal(canExpire(note, false), false);
  assert.equal(add(note, spelling).open, "d");
});

test("later completions cannot retarget a draft or diff", () => {
  let stack = add({ results: [] }, spelling);
  stack = changeStack(stack, { type: "open", id: "s" });
  for (let i = 0; i < 20; i++) stack = add(stack, { ...dictation, run_id: String(i) });
  assert.equal(stack.open, "s");
  assert.equal(changeStack(stack, { type: "expire" }), stack);
  assert.deepEqual(stack.results.map(r => r.id), ["s", "19"]);
  assert.deepEqual(changeStack(stack, { type: "back" }), { results: stack.results });
  assert.deepEqual(changeStack(stack, { type: "close", id: "s" }).results.map(r => r.id), ["19"]);
});

test("reviewing copy-only retry feedback never opens the preference editor", () => {
  const item = { outcome: "retried", can_choose_retry: false };
  assert.deepEqual(reviewTarget(item, 0), { preview: undefined, view: "original" });
  assert.deepEqual(reviewTarget(item, 1), { preview: undefined, view: "final" });
  assert.deepEqual(reviewTarget({ ...item, can_choose_retry: true }, 0), { preview: 0, view: "final" });
});

test("the active preview, original, and delivered version have separate identities", () => {
  const item = { variants: ["raw", "edited", null, "final"], selected: 3 };
  const vote = { version: viewedVersion(item, 1, false), helpful: false, note: "typo" };
  assert.equal(vote.version, 1);
  item.selected = 0;
  assert.equal(forVersion(vote, 1, 3), vote);
  assert.equal(forVersion(vote, viewedVersion(item, 1, true), 3), null);
  assert.equal(forVersion(vote, 3, 3), null);
  assert.equal(viewedVersion({ variants: [] }, -1, false), undefined);
});
