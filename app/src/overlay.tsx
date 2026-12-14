import { useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { listen } from "@tauri-apps/api/event";
import { onUiEvent, type UiEvent } from "./api";
import { invoke } from "@tauri-apps/api/core";
import { Feedback } from "./Feedback";
import { keyboard } from "./keyboard";
import "./overlay.css";

const quiet = Array<number>(7).fill(0);

type Done = Extract<UiEvent, { type: "done" }>;

function Overlay() {
  const [levels, setLevels] = useState(quiet);
  // `event` always tracks the engine; `review` pins the result whose note is open
  // so new events update the status line without remounting the editor.
  const [event, setEvent] = useState<UiEvent>({ type: "idle" });
  const [review, setReview] = useState<Done | null>(null);
  const editing = useRef(false);
  function edit(open: boolean, result: Done) {
    editing.current = open;
    void invoke("feedback_editor", { editing: open }).then(() => {
      if (open && editing.current && !document.activeElement?.matches("textarea"))
        document.querySelector("textarea")?.focus();
    });
    if (open) return setReview(old => old?.run_id === result.run_id ? old : result);
    setReview(null);
    // Mirror native `close`: only an active recording or run survives; the result,
    // and any message or newer result that arrived while editing, are finished.
    setEvent(current => ["listening", "hands_free", "working"].includes(current.type)
      ? current : { type: "idle" });
  }
  useEffect(() => {
    const unlisten = onUiEvent((next) => {
      if (next.type === "listening" || next.type === "hands_free") setLevels(quiet);
      setEvent(next);
    });
    const meter = listen<number>("duma-level", ({ payload }) => setLevels(old => [...old.slice(1), payload]));
    return () => { void unlisten.then(f => f()); void meter.then(f => f()); };
  }, []);

  const result = review ?? (event.type === "done" ? event : null);
  const status = event === review ? null : event;
  if (!review && event.type === "idle") return null;
  const tone = (shown: UiEvent | null) => shown?.type === "message" ? shown.level : shown?.type ?? "idle";
  return (
    <div className="stage">
      <div className={`pill ${tone(review ?? event)}`} role="status">
        {review ? status && status.type !== "idle" &&
          <div className={`live ${tone(status)}`} aria-live="polite"><Status event={status} levels={levels} /></div>
          : <Status event={event} levels={levels} />}
        {result?.run_id &&
          <Feedback key={result.run_id} id={result.run_id} initial={null} compact onEditing={open => edit(open, result)} />}
      </div>
    </div>
  );
}

function Status({ event, levels }: { event: UiEvent; levels: number[] }) {
  const listening = event.type === "listening" || event.type === "hands_free";
  return <>
    {listening ? <div className="wave" aria-hidden="true">
      {levels.map((peak, i) => <i key={i} className={`bar b${Math.round(peak / 10)}`} />)}
    </div> : <span className="dot" />}
    {event.type === "listening" && "Listening"}
    {event.type === "hands_free" && "Hands-free"}
    {event.type === "working" && event.label}
    {event.type === "done" && <span className="result">{event.paste_outcome === "Confirmed" ? "Pasted" : "Paste sent"}</span>}
    {event.type === "message" && <span className="message" title={keyboard.message(event.text)}>{keyboard.message(event.text)}</span>}
  </>;
}

createRoot(document.getElementById("root")!).render(<Overlay />);
