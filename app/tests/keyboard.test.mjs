import assert from "node:assert/strict";
import test from "node:test";
import { keyboardFor } from "../src/keyboard.ts";

test("Mac shortcuts use native symbols, spoken names and recording hints", () => {
  const keyboard = keyboardFor("MacIntel");
  assert.equal(keyboard.meta, "Cmd");
  assert.equal(keyboard.display("Cmd+Alt+U"), "⌘⌥U");
  assert.equal(keyboard.describe("Cmd+Alt+U"), "Command + Option + U");
  assert.equal(keyboard.display("Cmd+Ctrl+V"), "⌘⌃V");
  assert.equal(keyboard.message("Press Cmd+Ctrl+V to insert the result."), "Press ⌘⌃V to insert the result.");
  assert.equal(keyboard.display("Cmd+Ctrl+Shift+V"), "⌘⌃⇧V");
  assert.equal(keyboard.describe("Cmd+Ctrl+Shift+V"), "Command + Control + Shift + V");
  assert.equal(keyboard.describe("Ctrl+Shift+Space"), "Control + Shift + Space");
  assert.equal(keyboard.modifierHint, "Add Control, Option or Command.");
  assert.equal(keyboard.display("Fn"), "Fn");
});

test("the same saved binding follows the target platform", () => {
  const binding = "Ctrl+Alt+1";
  assert.equal(keyboardFor("MacIntel").display(binding), "⌃⌥1");
  assert.equal(keyboardFor("Win32").display(binding), binding);
});
