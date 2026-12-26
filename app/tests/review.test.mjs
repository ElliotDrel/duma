import assert from "node:assert/strict";
import test from "node:test";
import { changeStack, completed, draftAction, expiryDelay, feedbackEdit, noticeDelay, reviewFeedback, reviewStatus, reviewTarget, viewedVersion } from "../src/review.ts";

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

test("live speech and primary messages take precedence over concurrent checks", () => {
  const check = { ...spelling, working: true, run_id: null, label: "Spell check" };
  const notice = { ...check, working: false, label: "Try again." };
  for (const event of [{ type: "listening" }, { type: "hands_free" }, { type: "message", text: "No changes" }]) {
    assert.equal(reviewStatus(event, check), event);
    assert.equal(reviewStatus(event, notice), event);
  }
  assert.equal(reviewStatus({ type: "idle" }, notice), notice);
  assert.equal(reviewStatus({ type: "idle" }, null), null);
});

test("the notice lifetime is independent of an older result and its hover grace", () => {
  const result = add({ results: [] }, dictation);
  const hover = changeStack(result, { type: "hover", id: "d" });
  assert.equal(expiryDelay(changeStack(hover, { type: "leave" }), false), 2000);
  assert.equal(noticeDelay({ type: "message", level: "error", text: "Check History" }), 4000);
  assert.equal(noticeDelay({ type: "message", level: "info", text: "No changes" }), 4000);
  assert.equal(noticeDelay({ ...spelling, run_id: null }), 2500);
  assert.equal(noticeDelay({ ...dictation, run_id: null }), 900);
  assert.equal(noticeDelay({ ...spelling, run_id: null, working: true }), null);
  assert.equal(noticeDelay(spelling), null);
  assert.equal(noticeDelay(dictation), null);
});

test("hover pauses expiry and the pointer stays over the same result", () => {
  let stack = add({ results: [] }, spelling);
  const original = stack;
  assert.equal(expiryDelay(stack, false), 4000);
  stack = changeStack(stack, { type: "hover", id: "s", expected: original });
  assert.equal(expiryDelay(stack, false), null);
  stack = add(stack, dictation);
  assert.equal(stack.results.at(-1).id, "s");
  assert.equal(changeStack(stack, { type: "expire", expected: stack }), stack);
  const left = changeStack(stack, { type: "leave" });
  assert.equal(expiryDelay(left, false), 2000);
  assert.equal(changeStack(left, { type: "hover", id: "s", expected: original }), left);
  assert.equal(changeStack(left, { type: "expire", expected: original }), left);
  const back = changeStack(left, { type: "hover", id: "s" });
  assert.equal(expiryDelay(back, false), null);
  assert.equal(changeStack(back, { type: "expire", expected: left }), back);
  assert.equal(expiryDelay(add(left, { ...dictation, run_id: "fresh" }), false), 4000);
  assert.deepEqual(changeStack(left, { type: "expire", expected: left }), { results: [] });
});

test("formatting choices pause expiry without replacing a result or its editor", () => {
  const result = add({ results: [] }, dictation);
  assert.equal(expiryDelay(result, false), 4000);
  assert.equal(expiryDelay(result, true), null);
  assert.equal(completed({ type: "formatting", run_id: "choice", open: true }), undefined);
  const note = changeStack(result, { type: "open", id: "d" });
  assert.equal(expiryDelay(note, true), null);
  assert.equal(expiryDelay(note, false), null);
  assert.equal(add(note, spelling).open, "d");
});

test("later completions cannot retarget a draft or diff", () => {
  let stack = add({ results: [] }, spelling);
  stack = changeStack(stack, { type: "open", id: "s" });
  for (let i = 0; i < 20; i++) stack = add(stack, { ...dictation, run_id: String(i) });
  assert.equal(stack.open, "s");
  assert.equal(changeStack(stack, { type: "expire", expected: stack }), stack);
  assert.deepEqual(stack.results.map(r => r.id), ["s", "19"]);
  assert.deepEqual(changeStack(stack, { type: "back" }), { results: stack.results });
  const closed = changeStack(stack, { type: "close", id: "s" });
  assert.deepEqual(closed, { results: [stack.results[1]] });
  assert.equal(expiryDelay(closed, false), 4000);
  for (const type of ["open", "compare", "hover", "close"])
    assert.equal(changeStack(closed, { type, id: "s" }), closed);
});

test("feedback owns its mode and closing another row preserves the active review", () => {
  const pair = add(add({ results: [] }, dictation), spelling);
  const diff = changeStack(pair, { type: "compare", id: "d" });
  assert.equal(diff.compare, true);
  const note = changeStack(diff, { type: "open", id: "s" });
  assert.equal(note.open, "s");
  assert.equal(note.compare, false);
  const pinned = changeStack(note, { type: "close", id: "d" });
  assert.equal(pinned.open, "s");
  assert.equal(expiryDelay(pinned, false), null);
  assert.deepEqual(changeStack(pinned, { type: "close", id: "s" }), { results: [] });

  const hover = changeStack(pair, { type: "hover", id: "d" });
  assert.equal(changeStack(hover, { type: "close", id: "s" }).hover, "d");
  assert.equal(changeStack(hover, { type: "close", id: "d" }).hover, undefined);
});

test("reviewing copy-only retry feedback never opens the preference editor", () => {
  const item = { outcome: "retried", can_choose_retry: false, variants: ["raw", "final"] };
  assert.deepEqual(reviewTarget(item, 0), { preview: undefined, view: "original" });
  assert.deepEqual(reviewTarget(item, 1), { preview: undefined, view: "final" });
  assert.deepEqual(reviewTarget({ ...item, can_choose_retry: true }, 0), { preview: 0, view: "final" });
});

test("the active preview, original, and delivered version have separate identities", () => {
  const item = { variants: ["raw", "edited", null, "final"], original: "raw", selected: 3 };
  const vote = { version: viewedVersion(item, 1, false), helpful: false, note: "typo" };
  assert.equal(vote.version, 1);
  item.selected = 0;
  item.feedback = vote;
  assert.equal(reviewFeedback(item, 1).rated, vote);
  assert.equal(reviewFeedback(item, viewedVersion(item, 1, true)).rated, null);
  assert.equal(reviewFeedback(item, 3).rated, null);
  assert.equal(viewedVersion({ variants: [] }, -1, false), undefined);
});

test("a recovered selection cannot rate the only stored version, which is the correction", () => {
  const feedback = { helpful: true, version: 0, note: "" };
  const item = { variants: ["fixed"], original: null, feedback, outcome: "confirmed" };
  const source = reviewFeedback(item, viewedVersion(item, 0, true));
  assert.equal(source.version, null);
  assert.equal(source.rated, null);
  assert.equal(reviewFeedback(item, viewedVersion(item, 0, false)).rated, feedback);
  assert.deepEqual(reviewTarget(item, 0), { preview: undefined, view: "final" });
  assert.deepEqual(reviewTarget({ ...item, outcome: "retried" }, 0), { preview: undefined, view: "final" });
});

test("blank or missing previews cannot rate a result, but a failed attempt can still receive feedback", () => {
  const item = { variants: ["raw", "  ", null, "final"], original: "raw" };
  assert.equal(reviewFeedback(item, 1).version, null);
  assert.equal(reviewFeedback(item, 2).version, null);
  assert.equal(reviewFeedback(item, 9).version, null);
  assert.equal(reviewFeedback(item, viewedVersion(item, 1, true)).version, 0);
  const attempt = { variants: [], feedback: { helpful: false, note: "No text" } };
  const target = reviewFeedback(attempt, viewedVersion(attempt, -1, true));
  assert.equal(target.version, undefined);
  assert.equal(target.rated, attempt.feedback);
});

test("opening a note prefers the local draft and never votes, even after its deletion", () => {
  const fresh = { version: 0, helpful: false, note: "Updated elsewhere" };
  const draft = { version: 0, helpful: true, note: "My draft" };
  const edit = feedbackEdit(fresh, null, 0);
  assert.equal(edit.next, fresh);
  assert.equal(edit.saveVote, false);
  assert.deepEqual(feedbackEdit(fresh, draft, 0), {
    next: draft, saveVote: false,
  });
  assert.deepEqual(feedbackEdit(null, null, 0), { next: null, saveVote: false });
  assert.deepEqual(feedbackEdit(null, draft, 0), { next: draft, saveVote: false });
});

test("a changed note or file waits for a vote reply and cannot bury a conflict or failure", () => {
  const vote = { helpful: false, note: "" };
  const pending = { next: vote, localOnly: false };
  for (const changed of [{ ...vote, note: "Correction" }, { ...vote, attachments: [{ id: "1", name: "shot.png" }] }]) {
    assert.equal(draftAction(changed, null, pending, false, true), "wait");
    assert.equal(draftAction(changed, null, null, true, true), "skip");
    assert.equal(draftAction(changed, vote, null, false, true), "write");
    assert.equal(draftAction(changed, null, pending, false, false), "write");
    assert.equal(draftAction(changed, null, null, true, false), "write");
    assert.equal(draftAction(changed, changed, null, false, true), "skip");
  }
});

test("resuming a local thumb does not vote until clicked, and quick reversals follow the pending vote", () => {
  const rated = { version: 1, helpful: true, note: "Submitted" };
  const draft = { version: 1, helpful: false, note: "Local", attachments: [{ id: "a", name: "a.png" }] };
  const resume = feedbackEdit(rated, draft, 1);
  assert.equal(resume.next, draft);
  assert.equal(resume.saveVote, false);
  const vote = feedbackEdit(rated, resume.next, 1, false);
  assert.equal(vote.next, draft);
  assert.equal(vote.saveVote, true);
  assert.equal(feedbackEdit(rated, draft, 1, true).saveVote, false);
  assert.equal(feedbackEdit(vote.next, draft, 1, false).saveVote, false);
  assert.deepEqual(feedbackEdit(vote.next, draft, 1, true), {
    next: { ...draft, helpful: true }, saveVote: true,
  });
});

test("an explicit thumb click changes the vote without losing an active correction", () => {
  const draft = { helpful: true, note: "Correction", attachments: [{ id: "shot", name: "file.png" }] };
  assert.deepEqual(feedbackEdit(null, draft, 0, true), {
    next: { ...draft, version: 0 }, saveVote: true,
  });
  assert.deepEqual(feedbackEdit(draft, null, 3, false), {
    next: { ...draft, version: 3, helpful: false }, saveVote: true,
  });
  assert.equal(feedbackEdit(draft, null, 3, true).saveVote, false);
});

test("a draft on the original blocks the pill and other previews without hiding its own editor", () => {
  const draft = { version: 0, helpful: false, note: "unfinished", attachments: [{ id: "x", name: "draft.txt" }] };
  const item = { variants: ["raw", "edited", null, "final"], selected: 1, feedback: null, draft };
  for (const preview of [undefined, 1, 3]) {
    const target = reviewFeedback(item, preview);
    assert.equal(target.conflict, 0);
    assert.equal(target.draft, null);
  }
  assert.equal(reviewFeedback(item, 0).draft, draft);
  assert.equal(reviewFeedback(item, 0).conflict, undefined);
  item.draft = null;
  assert.equal(reviewFeedback(item).conflict, undefined);
});

test("a numeric final save stays visible on the pill even when History prefers the original", () => {
  const rating = { version: 3, helpful: true, note: "final" };
  const item = { variants: ["original", "edited", null, "final"], selected: 0, feedback: rating };
  assert.equal(reviewFeedback(item).version, 3);
  assert.equal(reviewFeedback(item).rated, rating);
  assert.equal(reviewFeedback(item, 0).rated, null);
  item.feedback = { ...rating, version: 0 };
  assert.equal(reviewFeedback(item).rated, null);
});

test("legacy backups belong to delivery and attempts without output have no version", () => {
  const draft = { helpful: true, note: "unfinished" };
  const item = { variants: ["raw", "final"], draft, feedback: null };
  assert.equal(reviewFeedback(item, 0).conflict, 1);
  assert.equal(reviewFeedback(item).draft, draft);
  assert.equal(reviewFeedback({ ...item, variants: [] }).version, undefined);
  assert.equal(reviewFeedback({ ...item, variants: [] }).draft, draft);
});
