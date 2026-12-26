import { useEffect, useLayoutEffect, useMemo, useReducer, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { listen } from "@tauri-apps/api/event";
import { api, invoke, onUiEvent, startSession, type HistoryItem, type UiEvent } from "./api";
import { Feedback } from "./Feedback";
import { keyboard } from "./keyboard";
import { proseDiff } from "./proseDiff";
import { changeStack, completed, expiryDelay, isListening, noticeDelay, reviewStatus, type Result } from "./review";
import "./overlay.css";

const quiet = Array<number>(7).fill(0);

function Comparison({ id, label, close }: Result & { close: () => void }) {
  const [item, setItem] = useState<HistoryItem | null>();
  useEffect(() => {
    let active = true;
    void api.feedbackResult(id).then(row => {
      if (active) setItem(row.id === id ? row : null);
    }, () => { if (active) setItem(null); });
    return () => { active = false; };
  }, [id]);
  // Compare against the delivered version, even if a later choice changed Paste last.
  const parts = useMemo(() => item?.original != null ? proseDiff(item.original, item.text) : [], [item]);
  return <div className="result-comparison">
    <button onClick={close} autoFocus onKeyDown={e => { if (e.key === "Escape") close(); }}>Back</button>
    <strong>{label}</strong>
    <p>{item === undefined ? "Loading…" : !item ? "Result unavailable. Check History." :
      item.original == null ? item.text : parts.map((p, i) => p.removed
        ? <del key={i}>{p.value}</del> : p.added ? <ins key={i}>{p.value}</ins> : p.value)}</p>
  </div>;
}

function Overlay() {
  const [choices, setChoices] = useState<string[]>([]);
  const [levels, setLevels] = useState(quiet);
  const [event, setEvent] = useState<UiEvent>({ type: "idle" });
  const [secondary, setSecondary] = useState<Extract<UiEvent, { type: "secondary" }> | null>(null);
  const [stack, dispatch] = useReducer(changeStack, { results: [] });
  const [compare, setCompare] = useState(false);
  const editing = !!stack.open;
  const status = reviewStatus(event, secondary);
  const rows = editing ? 1 : stack.results.length ? stack.results.length + Number(!!status) : 0;
  const notice = !rows && (noticeDelay(event) !== null || noticeDelay(secondary) !== null);
  // A live status can become a result without changing the window height.
  // Never re-focus an editor when a new result arrives behind it.
  const visibleResults = editing ? null : stack.results;
  const active = useRef(false);

  useEffect(() => {
    if (!rows && !active.current) return;
    // The last result can leave before a newer notice. Release the hit area
    // immediately and close the passive window when that notice expires.
    active.current = !!rows || notice;
    void invoke<number | null>("feedback_editor", { editing, rows, notice }).then(offset => {
      // A window appearing under a stationary pointer may never get mouseenter.
      const result = offset != null && visibleResults?.at(-1 - offset);
      if (result) dispatch({ type: "hover", id: result.id, expected: stack });
      if (editing && !document.activeElement?.matches("textarea"))
        document.querySelector("textarea")?.focus();
    });
  }, [editing, rows, visibleResults, notice, stack.open]);

  useEffect(() => {
    // Standalone messages already have a native timeout. During review the
    // native window defers to React, independent of result hover and grace.
    const delay = noticeDelay(event);
    if (!active.current || delay === null) return;
    const timer = window.setTimeout(() => {
      setEvent(current => current === event ? { type: "idle" } : current);
    }, delay);
    return () => window.clearTimeout(timer);
  }, [event]);

  useLayoutEffect(() => {
    const delay = expiryDelay(stack, choices.length > 0);
    if (delay === null) return;
    const timer = window.setTimeout(() => dispatch({ type: "expire", expected: stack }), delay);
    return () => window.clearTimeout(timer);
  }, [stack, choices.length]);

  useEffect(() => {
    let dismiss: number | undefined;
    const unlisten = onUiEvent(next => {
      if (next.type === "formatting") {
        setChoices(old => next.open ? [...old, next.run_id] : old.filter(id => id !== next.run_id));
        return;
      }
      const result = completed(next);
      if (result) dispatch({ type: "result", result });
      if (next.type === "secondary") {
        window.clearTimeout(dismiss);
        setSecondary(result ? null : next);
        const delay = noticeDelay(next);
        if (delay !== null) dismiss = window.setTimeout(() => setSecondary(null), delay);
        return;
      }
      if (next.type === "done" || next.type === "idle" || next.type === "message") setSecondary(null);
      if (isListening(next)) setLevels(quiet);
      setEvent(result ? { type: "idle" } : next);
    });
    const meter = listen<number>("duma-level", ({ payload }) => setLevels(old => [...old.slice(1), payload]));
    return () => { window.clearTimeout(dismiss); void unlisten.then(f => f()); void meter.then(f => f()); };
  }, []);

  const tone = (shown: UiEvent) => shown.type === "message" || shown.type === "secondary" ? shown.level : shown.type;
  const pending = choices[0];
  const choose = (choice: "plain" | "cancel") =>
    void invoke("formatting_choice", { runId: pending, choice });
  const prompt = pending && <div className="pill formatting" key={pending} role="group" aria-label="Replacement formatting"
    onMouseDown={e => e.preventDefault()}>
    <span>Formatting may be lost.</span>
    <button onClick={() => choose("cancel")}>Cancel</button>
    <button onClick={() => choose("plain")}>Replace as plain text</button>
  </div>;
  if (!stack.results.length) return !pending && !status ? null : (
    <div className="stage">
      {prompt}
      {!pending && secondary && <div className={`pill secondary ${tone(secondary)}`} role="status">
        <Status event={secondary} levels={levels} />
      </div>}
      {!pending && event.type !== "idle" && <div className={`pill ${tone(event)}`} role="status"><Status event={event} levels={levels} /></div>}
    </div>
  );
  return <div className="stage reviewing" onMouseLeave={() => dispatch({ type: "leave" })}>
    {prompt}
    {!editing && status && <div className={`pill live-status ${tone(status)}`} role="status">
      <Status event={status} levels={levels} />
    </div>}
    {stack.results.map(({ id, label }) => {
      const current = stack.open === id;
      return <div key={id} className="pill done" hidden={editing && !current}
        onMouseEnter={() => dispatch({ type: "hover", id })} onMouseLeave={() => dispatch({ type: "leave" })}>
        {current && !compare && !status && <div className="live done" role="status">{label}</div>}
        {current && status && <div className={`live ${tone(status)}`} role="status"><Status event={status} levels={levels} /></div>}
        {!current && <button className="result" title="Show changes" onClick={() => {
          setCompare(true);
          dispatch({ type: "open", id });
        }}>{label}</button>}
        {current && compare ? <Comparison id={id} label={label} close={() => {
          setCompare(false);
          dispatch({ type: "back" });
        }} /> :
          <Feedback id={id} initial={null} compact shortcut={isListening(event) ? "" : undefined} onEditing={open => {
            if (open) dispatch({ type: "open", id });
            else dispatch({ type: "close", id });
          }} />}
      </div>;
    })}
  </div>;
}

function Status({ event, levels }: { event: UiEvent; levels: number[] }) {
  return <>
    {isListening(event) ? <div className="wave" aria-hidden="true">
      {levels.map((peak, i) => <i key={i} className={`bar b${Math.round(peak / 10)}`} />)}
    </div> : <span className="dot" />}
    {event.type === "listening" && "Listening"}
    {event.type === "hands_free" && "Hands-free"}
    {event.type === "working" && event.label}
    {event.type === "secondary" && <span>{keyboard.message(event.label)}</span>}
    {event.type === "done" && <span className="result">{event.action} · {event.paste_outcome === "Confirmed" ? "Pasted" : "Paste sent"}</span>}
    {event.type === "message" && <span className="message" title={keyboard.message(event.text)}>{keyboard.message(event.text)}</span>}
  </>;
}

void startSession(() => {
  const root = createRoot(document.getElementById("root")!);
  root.render(<Overlay />);
  return () => root.unmount();
});
