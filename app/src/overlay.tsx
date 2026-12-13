import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { onUiEvent, type UiEvent } from "./api";
import { listen } from "@tauri-apps/api/event";
import "./overlay.css";

type View = { tone: "listen" | "work" | "done" | "info" | "error"; label: string; text: string };

function reduce(view: View | null, event: UiEvent): View | null {
  switch (event.type) {
    case "hands_free":
      return { tone: "listen", label: "Hands-free · Fn to finish · Esc to cancel", text: "" };
    case "listening":
      return {
        tone: "listen",
        label: "Listening",
        text: "",
      };
    case "working":
      return { tone: "work", label: event.label, text: "" };
    case "done": {
      const label = event.paste_outcome === "Confirmed" ? "Field changed" : "Paste sent · unverified";
      return { tone: "done", label: `${label} · ${(event.ms / 1000).toFixed(1)} s`, text: event.text };
    }
    case "message":
      return { tone: event.level === "error" ? "error" : "info", label: event.level === "error" ? "Couldn't finish" : "Duma", text: event.text };
    case "idle":
      return null;
    default:
      return view;
  }
}

function Overlay() {
  const [levels, setLevels] = useState<number[]>(Array(19).fill(0));
  const [view, setView] = useState<View | null>(null);
  useEffect(() => {
    const unlisten = onUiEvent((event) => {
      if (event.type === "listening" || event.type === "hands_free") setLevels(Array(19).fill(0));
      setView((current) => reduce(current, event));
    });
    const meter = listen<number>("duma-level", ({ payload }) => setLevels(old => [...old.slice(1), payload]));
    return () => { void unlisten.then(f => f()); void meter.then(f => f()); };
  }, []);
  if (!view) return null;
  const tail = view.text.length > 140 ? "…" + view.text.slice(-140) : view.text;
  return (
    <div className="stage">
      <div className={`pill ${view.tone}`}>
        {view.tone === "listen" ? <div className="wave" aria-hidden="true">
          {levels.map((peak, i) => <i key={i} className={`bar b${Math.round(peak / 10)}`} />)}
        </div> : <span className="dot" />}
        <div className="body">
          <div className="label">{view.label}</div>
          {tail && <div className="text">{tail}</div>}
        </div>
      </div>
    </div>
  );
}

createRoot(document.getElementById("root")!).render(<Overlay />);
