import { useEffect, useEffectEvent, useLayoutEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, currentEpoch, invoke, type Rating } from "./api";
import { keyboard } from "./keyboard";
import "./feedback.css";

// Each webview has one native close guard, even if several History rows are open.
const pending = new Set<string>();
function guard(id: string, dirty: boolean) {
  const wasDirty = pending.size > 0;
  if (dirty) pending.add(id);
  else pending.delete(id);
  const isDirty = pending.size > 0;
  if (wasDirty !== isDirty) {
    void invoke("feedback_pending", { pending: isDirty, orphaned: orphans.size > 0 });
  }
}

// Drafts whose row unmounted before a save succeeded. The row gives up its
// close guard, since nothing on screen could clear it. Still defer automatic
// restarts until it mounts again and the writer saves or discards the draft.
const orphans = new Map<string, Rating>();

// One listener for the whole History list. A save in the other window can
// update a displayed rating, but must never replace a note being written.
type Saved = { epoch: string; id: string; feedback: Rating; purpose: "rating" | "submit" };
const receive = new Map<string, (feedback: Rating | null, purpose: Saved["purpose"] | "discard") => void>();
void listen<{ epoch: string; id: string; feedback: Rating | null }>("duma://draft-discarded", ({ payload }) => {
  if (payload.epoch === currentEpoch()) receive.get(payload.id)?.(payload.feedback, "discard");
});
void listen<Saved>("duma://feedback-saved", ({ payload }) => {
  if (payload.epoch === currentEpoch()) receive.get(payload.id)?.(payload.feedback, payload.purpose);
});

type Props = {
  id: string;
  initial: Rating | null;
  backupNote?: Rating | null;
  compact?: boolean;
  onEditing?: (editing: boolean) => void;
};

export function Feedback({ id, initial, backupNote, compact = false, onEditing }: Props) {
  const orphan = orphans.get(id);
  const [rating, setRating] = useState(orphan ?? initial);
  const [editing, setEditing] = useState(!!orphan);
  const [prompt, setPrompt] = useState(false);
  const [status, setStatus] = useState(orphan ? "Save failed" : "Saved");
  const [fileError, setFileError] = useState("");
  const [attaching, setAttaching] = useState(false);
  const draft = useRef(orphan ?? initial);
  const local = useRef(backupNote);
  const [resumable, setResumable] = useState(backupNote);
  const mounted = useRef(false);
  const saved = useRef(initial);
  const committed = useRef(initial);
  const submitted = useRef(false);
  const queued = useRef<Rating | null>(null);
  const writes = useRef<Promise<void> | null>(null);
  const chooser = useRef<HTMLInputElement>(null);
  const choosing = useRef(false);
  const uploading = useRef(false);
  const textarea = useRef<HTMLTextAreaElement>(null);
  const root = useRef<HTMLDivElement>(null);

  // Pending writes need the latest backup immediately. The Resume button
  // needs a render even when a refresh changes only the backup.
  function rememberBackup(next?: Rating | null) {
    local.current = next;
    setResumable(next);
  }

  function change(next: Rating) {
    draft.current = next;
    setRating(next);
    setStatus("Unsaved");
    guard(id, true);
  }

  function save(purpose: "draft" | "rating" | "submit" = "draft") {
    const next = draft.current;
    const backedUp = purpose === "draft" || (purpose === "rating" && !!next && (next.note !== (saved.current?.note ?? "") || next.attachments !== saved.current?.attachments || !!local.current));
    if (!next || (purpose === "draft" && (next === saved.current || next === queued.current))) return writes.current;
    if (purpose === "submit") submitted.current = false;
    queued.current = next;
    setStatus("Saving…");
    // Invoke immediately on a thumb click. Serialize only overlapping writes.
    const write = () => api.feedback(id, next, purpose);
    const request = writes.current ? writes.current.then(write) : write();
    const finish = (ok: boolean) => {
      if (ok) {
        if (purpose === "submit") {
          rememberBackup(null);
          committed.current = next;
          submitted.current = true;
        }
        if (purpose === "rating") committed.current = { note: "", ...committed.current, helpful: next.helpful };
        if (backedUp) rememberBackup(next);
        saved.current = next;
        orphans.delete(id);
      }
      if (queued.current !== next || writes.current !== active) return;
      queued.current = null;
      writes.current = null;
      if (draft.current !== next) return;
      if (ok && !uploading.current && (purpose === "submit" || (purpose === "rating" && !local.current && !next.note && !next.attachments?.length))) guard(id, false);
      setStatus(ok ? (backedUp ? "Draft saved locally" : "Saved") : "Save failed");
    };
    const active = request.then(() => finish(true), () => finish(false));
    writes.current = active;
    return writes.current;
  }

  function edit(helpful?: boolean) {
    if (!editing && local.current) change(local.current);
    if (helpful !== undefined && (committed.current?.helpful !== helpful || draft.current?.helpful !== helpful)) {
      change({ note: "", ...draft.current, helpful });
      void save("rating");
    }
    setEditing(true);
    onEditing?.(true);
    setPrompt(false);
    textarea.current?.focus();
  }

  async function done() {
    if (uploading.current) return;
    await save("submit");
    if (!submitted.current || saved.current !== draft.current || queued.current) return;
    close();
  }

  async function discard() {
    const current = draft.current;
    if (!current || uploading.current) return;
    await writes.current;
    try {
      await api.feedback(id, current, "discard", local.current ?? null);
      if (draft.current !== current) return;
      rememberBackup(null);
      saved.current = committed.current;
      close();
    } catch { setStatus("Save failed"); }
  }

  function close() {
    draft.current = saved.current;
    setRating(saved.current);
    setStatus("Saved");
    setFileError("");
    orphans.delete(id);
    guard(id, false);
    setPrompt(false);
    setEditing(false);
    onEditing?.(false);
  }

  const leave = useEffectEvent(() => {
    if (choosing.current) return;
    if (pending.has(id)) {
      setPrompt(true);
      void save();
    } else if (compact) close();
  });
  const backup = useEffectEvent(() => { void save(); });

  // After unmount no editor can retry or discard, so hand the draft to
  // `orphans` and drop the guard once the last save and upload have settled.
  function release() {
    if (mounted.current || uploading.current) return;
    if (draft.current && draft.current !== saved.current) orphans.set(id, draft.current);
    guard(id, false);
  }
  const adopt = useEffectEvent(() => {
    if (!orphans.delete(id)) return;
    guard(id, true);
    onEditing?.(true);
  });
  const abandon = useEffectEvent(() => {
    if (pending.has(id)) void Promise.resolve(save()).then(release);
  });

  useEffect(() => {
    mounted.current = true;
    adopt();
    return () => {
      mounted.current = false;
      abandon();
    };
  }, [id]);

  useLayoutEffect(() => {
    if (editing || pending.has(id)) return;
    rememberBackup(backupNote);
    draft.current = committed.current = saved.current = initial;
    setRating(initial);
  }, [initial, backupNote]);

  useEffect(() => {
    receive.set(id, (next, purpose) => {
      if (editing && purpose !== "discard") return;
      if (purpose === "discard") {
        const previous = local.current;
        const matchesBackup = previous && draft.current && previous.helpful === draft.current.helpful &&
          previous.note === draft.current.note && previous.attachments === draft.current.attachments;
        const untouched = !writes.current && !uploading.current && (draft.current === saved.current || matchesBackup);
        rememberBackup(null);
        committed.current = next;
        if (untouched) {
          saved.current = next;
          close();
          return;
        }
      }
      if (pending.has(id)) return;
      if (purpose === "submit") rememberBackup(null);
      draft.current = committed.current = saved.current = next;
      setRating(next);
    });
    return () => { receive.delete(id); };
  }, [id, editing]);

  useEffect(() => {
    if (!editing) return;
    const input = chooser.current;
    const cancelled = () => {
      choosing.current = false;
      textarea.current?.focus();
    };
    input?.addEventListener("cancel", cancelled);
    const timer = window.setInterval(backup, 15_000);
    const closing = listen("duma://finish-feedback", () => {
      if (pending.has(id)) textarea.current?.scrollIntoView({ block: "center" });
      leave();
    });
    const outside = (event: MouseEvent) => {
      if (root.current?.contains(event.target as Node)) return;
      if (pending.has(id)) {
        event.preventDefault();
        event.stopPropagation();
      }
      leave();
    };
    window.addEventListener("blur", leave);
    document.addEventListener("click", outside, true);
    return () => {
      clearInterval(timer);
      input?.removeEventListener("cancel", cancelled);
      void closing.then(off => off());
      window.removeEventListener("blur", leave);
      document.removeEventListener("click", outside, true);
      backup();
    };
  }, [editing, id]);

  async function attach(files: File[]) {
    if (!files.length || uploading.current) return;
    uploading.current = true;
    setAttaching(true);
    guard(id, true);
    setFileError("");
    for (const file of files) {
      try {
        const attachment = await api.attach(id, file);
        const current = draft.current!;
        change({ ...current, attachments: [...current.attachments ?? [], attachment] });
        await save();
      } catch {
        setFileError("Couldn’t attach " + file.name);
      }
    }
    uploading.current = false;
    setAttaching(false);
    if (!mounted.current) return release();
    guard(id, pending.has(id) || draft.current !== saved.current);
    textarea.current?.focus();
  }

  const note = rating ?? resumable;
  return <div ref={root} className={compact ? "feedback-compact" : "feedback-history"}>
    <div className="feedback" role="group" aria-label="Rate this result">
      {note && !editing && !compact && <button onClick={() => edit()}>
        {resumable ? "Resume draft" : note.note || note.attachments?.length ? "Edit note" : "Add note"}
      </button>}
      {[true, false].map(helpful => {
        const label = helpful ? "Helpful" : "Needs work";
        return <button key={String(helpful)} title={label} aria-label={label}
          aria-pressed={rating?.helpful === helpful} onClick={() => edit(helpful)}>
          <svg aria-hidden="true" width="14" height="14" viewBox="0 0 24 24" fill="none"
            stroke="currentColor" strokeWidth="1.8" strokeLinejoin="round">
            <path d={helpful
              ? "M3 10h4v11H3z M7 11l5-6V2c3 0 4 2 3 7h5a2 2 0 0 1 2 2l-2 8a2 2 0 0 1-2 2H9l-2-1z"
              : "M3 14h4V3H3z M7 13l5 6v3c3 0 4-2 3-7h5a2 2 0 0 0 2-2l-2-8a2 2 0 0 0-2-2H9L7 4z"} />
          </svg>
          {(!compact || editing) && label}
        </button>;
      })}
    </div>
    {editing && rating && <div className="feedback-note">
      <textarea autoFocus ref={textarea} rows={3} aria-label="Feedback note" value={rating.note}
        placeholder={rating.helpful ? "What did Duma get right?" : "What should Duma have written?"}
        onChange={event => change({ ...rating, note: event.target.value })}
        onPaste={event => {
          const images = [...event.clipboardData.files].filter(file => file.type.startsWith("image/"));
          if (images.length) {
            event.preventDefault();
            void attach(images);
          }
        }}
        onKeyDown={event => {
          if (event.key === "Escape") { event.preventDefault(); leave(); return; }
          if (event.key === "Enter" && (keyboard.mac ? event.metaKey : event.ctrlKey)) {
            event.preventDefault();
            void done();
          }
        }} />
      {!!rating.attachments?.length && <small>Only PNG, TXT and MD files can sync (8 MiB total). Other files stay on this device.</small>}
      {!!rating.attachments?.length && <div className="feedback-files">
        {rating.attachments.map(file => <button key={file.id} title={file.name}
          onClick={() => void api.openAttachment(id, file.id).catch(() => setFileError("Couldn’t open " + file.name))}>
          {file.name}
        </button>)}
      </div>}
      {fileError && <small role="alert" className="feedback-error">{fileError}</small>}
      <input type="file" multiple hidden ref={chooser}
        onChange={event => {
          choosing.current = false;
          void attach([...event.currentTarget.files ?? []]);
          event.currentTarget.value = "";
        }} />
      <div className="feedback-actions">
        <button title="Attach files" aria-label="Attach files" disabled={attaching}
          onClick={() => { choosing.current = true; chooser.current?.click(); }}>
          <svg aria-hidden="true" width="16" height="16" viewBox="0 0 24 24" fill="none"
            stroke="currentColor" strokeWidth="1.8" strokeLinecap="round">
            <path d="M21 11 12 20a6 6 0 0 1-8.5-8.5l10-10a4 4 0 0 1 5.7 5.7l-10 10a2 2 0 1 1-2.8-2.8L16 5"/>
          </svg>
        </button>
        <small role="status" className={status === "Save failed" ? "feedback-error" : ""}>
          {attaching ? "Attaching…" : status}
        </small>
        <button disabled={attaching} onClick={done}>{status === "Save failed" ? "Retry" : "Done"}</button>
      </div>
      {prompt && <div className="feedback-prompt" role="alertdialog" aria-label="Finish feedback?">
        <strong>{status === "Save failed" ? "Couldn’t save feedback" : "Finish feedback?"}</strong>
        <div className="feedback-actions">
          {status === "Save failed" && <button onClick={discard}>Discard</button>}
          <button onClick={() => { setPrompt(false); textarea.current?.focus(); }}>Keep editing</button>
          <button onClick={async () => { await save(); if (saved.current === draft.current) close(); }}>Keep local</button>
          <button onClick={done} disabled={attaching}>{status === "Save failed" ? "Retry" : "Done"}</button>
        </div>
      </div>}
    </div>}
  </div>;
}
