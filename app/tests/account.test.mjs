import assert from "node:assert/strict";
import test from "node:test";
import { emit } from "@tauri-apps/api/event";
import { mockIPC } from "@tauri-apps/api/mocks";
import { api, currentEpoch, startSession } from "../src/api.ts";

test("discard leaves a failed first backup in memory only and requires an exact stored draft", async () => {
  const writes = [];
  globalThis.document = { documentElement: { dataset: {} } };
  globalThis.window = { crypto };
  mockIPC((command, args) => {
    if (command === "status") return { epoch: "writer", channel: "dev" };
    writes.push({ command, args });
  }, { shouldMockEvents: true });
  await startSession(() => () => {});
  await api.discardDraft("run", null);
  await api.discardDraft("run", undefined);
  assert.deepEqual(writes, []);
  const draft = { version: 0, helpful: false, note: "private" };
  await api.discardDraft("run", draft);
  assert.deepEqual(writes, [{
    command: "save_feedback",
    args: { epoch: "writer", id: "run", purpose: "discard", feedback: draft, expected: draft },
  }]);
});

test("switching accounts unmounts the view and rejects late playback and queued edits", async () => {
  const actions = [];
  globalThis.document = { documentElement: { dataset: {} } };
  globalThis.window = { crypto, location: { reload: () => actions.push("reload") } };
  const playback = Promise.withResolvers();
  const feedback = Promise.withResolvers();
  const guard = Promise.withResolvers();
  mockIPC((command, args) => {
    if (command === "status") return { epoch: "session-a", channel: "dev" };
    assert.equal(args.epoch, "session-a");
    actions.push(command);
    if (command === "recording_audio") return playback.promise;
    if (command === "save_feedback") return feedback.promise;
    if (command === "feedback_pending") return guard.promise;
  }, { shouldMockEvents: true });

  await startSession(() => () => actions.push("unmount"));
  assert.equal(document.documentElement.dataset.channel, "dev");
  const audio = api.audio("run-a");
  const save = api.feedback("run-a", { helpful: true, note: "private" });
  const pending = api.feedbackPending(true, false);
  await emit("duma://account-changed");
  guard.resolve();
  await pending;
  await api.feedbackPending(false, true);
  playback.resolve(new ArrayBuffer(4));
  await assert.rejects(audio, /Account changed/);
  feedback.resolve();
  await assert.rejects(save, /Account changed/);
  await assert.rejects(api.feedback("run-a", { helpful: true, note: "private" }), /Account changed/);
  assert.equal(currentEpoch(), "");
  assert.deepEqual(actions, ["recording_audio", "save_feedback", "feedback_pending", "unmount", "reload"]);
});
