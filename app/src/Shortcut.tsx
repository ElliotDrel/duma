import { useEffect, useState, type KeyboardEvent } from "react";
import { api, type Settings } from "./api";

type Action = keyof Settings["hotkeys"];

export const labels = {
  dictate: "Dictate (hold to talk)",
  spell_check: "Spell check selection",
  paste_last: "Paste last result",
  cancel: "Cancel while active",
};

export const mac = navigator.platform.startsWith("Mac");
const symbols: Record<string, string> = { Ctrl: "⌃", Alt: "⌥", Shift: "⇧", Cmd: "⌘" };
const aliases: Record<string, string> = {
  Delete: "ForwardDelete", Backquote: "Grave", BracketLeft: "LeftBracket", BracketRight: "RightBracket",
  NumpadAdd: "KeypadPlus", NumpadSubtract: "KeypadMinus", NumpadEqual: "KeypadEquals",
};

export function display(binding: string) {
  return mac ? binding.split("+").map((part) => symbols[part] ?? part).join("") : binding;
}

// Use physical codes so Option and Shift never turn letters or digits into punctuation.
function binding(event: KeyboardEvent) {
  const key = aliases[event.code] ?? event.code.replace(/^(Key|Digit|Arrow)/, "").replace(/^Numpad/, "Keypad");
  if (!/^(?:[A-Z0-9]|F(?:[1-9]|1\d|2[0-4])|Keypad(?:\d|Plus|Minus|Equals|Decimal|Multiply|Divide|Enter)|Space|Escape|Enter|Tab|Backspace|ForwardDelete|Insert|Home|End|PageUp|PageDown|Left|Right|Up|Down|Minus|Equal|LeftBracket|RightBracket|Backslash|Semicolon|Quote|Comma|Period|Slash|Grave)$/.test(key)) return null;
  return [event.ctrlKey && "Ctrl", event.altKey && "Alt", event.shiftKey && "Shift",
    event.metaKey && (mac ? "Cmd" : "Win"), key].filter(Boolean).join("+");
}

export function Shortcut({ action, value, error, save }: {
  action: Action;
  value: string;
  error?: string;
  save: (value: string) => void;
}) {
  const [recording, setRecording] = useState(false);
  const [hint, setHint] = useState("");

  useEffect(() => {
    if (!recording) return;
    const stop = () => setRecording(false);
    void api.setShortcutMode("record").catch((reason) => {
      setHint(String(reason));
      stop();
    });
    window.addEventListener("blur", stop);
    return () => {
      window.removeEventListener("blur", stop);
      void api.setShortcutMode("global").catch((reason) => setHint(String(reason)));
    };
  }, [recording]);

  return (
    <div>
      <div className="row">
        <span>{labels[action]}</span>
        {mac && action === "dictate" && value !== "Fn" && (
          <button onClick={() => { setHint(""); save("Fn"); }}>Use Fn</button>
        )}
        <button className="shortcut" aria-label={labels[action]} aria-pressed={recording}
          onClick={(event) => {
            event.currentTarget.focus();
            setHint("");
            setRecording(!recording);
          }}
          onBlur={() => setRecording(false)}
          onKeyDown={(event) => {
            if (!recording) return;
            event.preventDefault();
            if (event.repeat || ["Control", "Alt", "Shift", "Meta"].includes(event.key)) return;
            if (mac && action === "dictate" && (event.key === "Fn" || event.code === "Fn")) {
              setHint("");
              setRecording(false);
              save("Fn");
              return;
            }
            if (event.code === "Escape" && action !== "cancel") {
              setHint("");
              setRecording(false);
              return;
            }
            const next = binding(event);
            if (!next) {
              setHint("Try a different key.");
              return;
            }
            // A bare or Shift-only key would be swallowed in every app while Duma runs.
            if (!(event.ctrlKey || event.altKey || event.metaKey) && !/(^|\+)(F\d+|Escape)$/.test(next)) {
              setHint(`Add ${mac ? "⌃, ⌥ or ⌘" : "Ctrl, Alt or Win"}.`);
              return;
            }
            setHint("");
            setRecording(false);
            save(next);
          }}>
          {recording ? "Press shortcut…" : display(value) || "Set shortcut"}
        </button>
      </div>
      {(hint || error) && <span className="error" role="alert">{hint || error}</span>}
    </div>
  );
}
