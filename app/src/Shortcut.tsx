import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import { api, type Settings } from "./api";
import { keyboard } from "./keyboard";

type Action = keyof Settings["hotkeys"];

export const core = { dictate: "Dictate", spell_check: "Spell Check" };
export type CoreAction = keyof typeof core;

export const labels = {
  dictate: "Dictate (hold to talk)",
  spell_check: "Spell check selection",
  solve_math: "Solve math selection",
  paste_last: "Paste last result",
  paste_raw: "Paste last raw dictation",
  cancel: "Cancel while active",
};

const { mac, display, describe, meta, modifierHint } = keyboard;
const aliases: Record<string, string> = {
  Delete: "ForwardDelete", Backquote: "Grave", BracketLeft: "LeftBracket", BracketRight: "RightBracket",
  NumpadAdd: "KeypadPlus", NumpadSubtract: "KeypadMinus", NumpadEqual: "KeypadEquals",
};

// Use physical codes so Option and Shift never turn letters or digits into punctuation.
function binding(event: KeyboardEvent) {
  const key = aliases[event.code] ?? event.code.replace(/^(Key|Digit|Arrow)/, "").replace(/^Numpad/, "Keypad");
  if (!/^(?:[A-Z0-9]|F(?:[1-9]|1\d|2[0-4])|Keypad(?:\d|Plus|Minus|Equals|Decimal|Multiply|Divide|Enter)|Space|Escape|Enter|Tab|Backspace|ForwardDelete|Insert|Home|End|PageUp|PageDown|Left|Right|Up|Down|Minus|Equal|LeftBracket|RightBracket|Backslash|Semicolon|Quote|Comma|Period|Slash|Grave)$/.test(key)) return null;
  return [event.ctrlKey && "Ctrl", event.altKey && "Alt", event.shiftKey && "Shift",
    event.metaKey && meta, key].filter(Boolean).join("+");
}

export function Shortcut({ action, value, error, save }: {
  action: Action;
  value: string;
  error?: string;
  save: (value: string) => void;
}) {
  const [recording, setRecording] = useState(false);
  const [hint, setHint] = useState("");
  const control = useRef<HTMLButtonElement>(null);
  const name = action === "dictate" || action === "spell_check" ? core[action] : labels[action];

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
      <div className="row binding">
        <span>{labels[action]}</span>
        {mac && action === "dictate" && value !== "Fn" && (
          <button onClick={() => { setHint(""); save("Fn"); }}>Use Fn</button>
        )}
        <button ref={control} id={`shortcut-${action}`} className="shortcut"
          aria-label={value ? labels[action] : `Set shortcut for ${name}`} aria-pressed={recording}
          title={describe(value)} aria-description={describe(value)}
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
              setHint(modifierHint);
              return;
            }
            setHint("");
            setRecording(false);
            save(next);
          }}>
          {recording ? "Press shortcut…" : display(value) || "Set shortcut"}
        </button>
        {value && <button className="unbind" aria-label={`Unbind ${name}`} title={`Unbind ${name}`}
          onClick={() => {
            setHint("");
            save("");
            control.current?.focus();
          }}>×</button>}
      </div>
      {(hint || error) && <span className="error" role="alert">{hint || error}</span>}
    </div>
  );
}
