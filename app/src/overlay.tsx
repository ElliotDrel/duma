import { useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { listen } from "@tauri-apps/api/event";
import { onUiEvent, type UiEvent } from "./api";
import { invoke } from "@tauri-apps/api/core";
import { Feedback } from "./Feedback";
import { keyboard } from "./keyboard";
import "./overlay.css";

const quiet = Array<number>(7).fill(0);

function Overlay() {
  const [levels, setLevels] = useState(quiet);
  const [event, setEvent] = useState<UiEvent>({ type: "idle" });
  const editing = useRef(false);
  function edit(open: boolean) {
    editing.current = open;
    void invoke("feedback_editor", { editing: open }).then(() => {
      if (open && editing.current) document.querySelector("textarea")?.focus();
    });
    if (!open) setEvent({ type: "idle" });
  }
  useEffect(() => {
    const unlisten = onUiEvent((next) => {
      if (editing.current) return;
      if (next.type === "listening" || next.type === "hands_free") setLevels(quiet);
      setEvent(next);
    });
    const meter = listen<number>("duma-level", ({ payload }) => setLevels(old => [...old.slice(1), payload]));
    return () => { void unlisten.then(f => f()); void meter.then(f => f()); };
  }, []);

  if (event.type === "idle") return null;
  const listening = event.type === "listening" || event.type === "hands_free";
  const tone = event.type === "message" ? event.level : event.type;
  return (
    <div className="stage">
      <div className={`pill ${tone}`} role="status">
        {listening ? <div className="wave" aria-hidden="true">
          {levels.map((peak, i) => <i key={i} className={`bar b${Math.round(peak / 10)}`} />)}
        </div> : <span className="dot" />}
        {event.type === "listening" && "Listening"}
        {event.type === "hands_free" && "Hands-free"}
        {event.type === "working" && event.label}
        {event.type === "done" && <span className="result">{event.paste_outcome === "Confirmed" ? "Pasted" : "Paste sent"}</span>}
        {event.type === "message" && <span className="message">{keyboard.message(event.text)}</span>}
        {event.type === "done" && event.run_id &&
          <Feedback key={event.run_id} id={event.run_id} initial={null} compact onEditing={edit} />}
      </div>
    </div>
  );
}

createRoot(document.getElementById("root")!).render(<Overlay />);
