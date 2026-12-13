import { useRef, useState } from "react";
import { api, type Rating } from "./api";
import { keyboard } from "./keyboard";

export function Feedback({ id, initial }: { id: string; initial: Rating | null }) {
  const [rating, setRating] = useState(initial);
  const [editing, setEditing] = useState(false);
  const [status, setStatus] = useState("");
  const writes = useRef<Promise<void> | null>(null);
  const timer = useRef<number>(undefined);

  // Keep quick edits in order, including a note followed by a changed rating.
  function save(next: Rating) {
    clearTimeout(timer.current);
    timer.current = undefined;
    setRating(next);
    setStatus("Saving…");
    // Send the click immediately. Only queue behind an actual in-flight write.
    const write = () => api.feedback(id, next);
    const pending = writes.current ? writes.current.then(write, write) : write();
    writes.current = pending;
    function finish(result: string) {
      if (writes.current !== pending) return;
      writes.current = null;
      if (timer.current == null) setStatus(result);
    }
    void pending.then(() => finish("Saved"), () => finish("Failed"));
  }

  function rate(helpful: boolean) {
    if (rating?.helpful !== helpful) save({ helpful, note: rating?.note ?? "" });
    setEditing(!helpful || rating?.helpful === helpful);
  }

  function changeNote(note: string) {
    if (!rating) return;
    clearTimeout(timer.current);
    const next = { ...rating, note };
    setRating(next);
    setStatus("Saving…");
    timer.current = window.setTimeout(() => save(next), 400);
  }

  return <>
    <div className="feedback">
      {rating && status === "Failed" && <button className="error" role="alert"
        onClick={() => save(rating)}>Couldn’t save · Retry</button>}
      {rating && !editing && <button onClick={() => setEditing(true)}>
        {rating.note ? "Edit note" : "Add note"}
      </button>}
      {[true, false].map(helpful => <button key={String(helpful)}
        aria-pressed={rating?.helpful === helpful} onClick={() => rate(helpful)}>
        <svg aria-hidden="true" width="14" height="14" viewBox="0 0 24 24" fill="none"
          stroke="currentColor" strokeWidth="1.8" strokeLinejoin="round"
          transform={helpful ? undefined : "rotate(180)"}>
          <path d="M3 10h4v11H3z M7 11l5-6V2c3 0 4 2 3 7h5a2 2 0 0 1 2 2l-2 8a2 2 0 0 1-2 2H9l-2-1z" />
        </svg>
        {helpful ? "Helpful" : "Needs work"}
      </button>)}
    </div>
    {editing && rating && <div className="feedback-note">
      <textarea autoFocus rows={2} aria-label="Feedback note" value={rating.note}
        placeholder={rating.helpful ? "What did Duma get right?" : "What was wrong, and what should Duma have written?"}
        onChange={event => changeNote(event.target.value)}
        onBlur={() => { if (timer.current != null) save(rating); }}
        onKeyDown={event => {
          if (event.key === "Escape" || (event.key === "Enter" && (keyboard.mac ? event.metaKey : event.ctrlKey))) {
            event.preventDefault();
            event.currentTarget.blur();
            setEditing(false);
          }
        }} />
      <div className="row">
        <small role="status">{status === "Saving…" ? status : status === "Failed" ? "Not saved" : "Saved on this device"}</small>
        <button onClick={() => setEditing(false)}>Done</button>
      </div>
    </div>}
  </>;
}
