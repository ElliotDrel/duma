// Saved bindings use the hotkey parser's tokens. Translate only at the UI boundary.
export function keyboardFor(platform: string) {
  const mac = platform.startsWith("Mac");
  const meta = mac ? "Cmd" : "Win";
  const names: Record<string, string> = mac
    ? { Cmd: "Command", Ctrl: "Control", Alt: "Option", Shift: "Shift" }
    : { Win: "Windows", Ctrl: "Ctrl", Alt: "Alt", Shift: "Shift" };
  const symbols: Record<string, string> = mac
    ? { Cmd: "⌘", Ctrl: "⌃", Alt: "⌥", Shift: "⇧" }
    : {};

  const display = (binding: string) =>
    binding.split("+").map(key => symbols[key] ?? key).join(mac ? "" : "+");
  return {
    mac,
    meta,
    modifierHint: `Add ${names.Ctrl}, ${names.Alt} or ${names[meta]}.`,
    display,
    message: (text: string) => text.replace(/\b(?:(?:Cmd|Ctrl|Alt|Shift|Win)\+)+\w+\b/g, display),
    describe: (binding: string) =>
      binding.split("+").map(key => names[key] ?? key).join(" + "),
  };
}

export const keyboard = keyboardFor(navigator.platform);
