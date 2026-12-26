import { useEffect, useEffectEvent, useLayoutEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, currentEpoch, type Rating } from "./api";
import { keyboard } from "./keyboard";
import { draftAction, feedbackEdit, reviewFeedback, type QueuedFeedback } from "./review";
import "./feedback.css";

// Each webview has one native close guard, even if several History rows are open.
const pending = new Set<string>();
function guard(id: string, dirty: boolean) {
  const wasDirty = pending.size > 0;
  if (dirty) pending.add(id);
  else pending.delete(id);
  const isDirty = pending.size > 0;
  if (wasDirty !== isDirty) void api.feedbackPending(isDirty, orphans.size > 0);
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
  version?: number;
  backupNote?: Rating | null;
  compact?: boolean;
  shortcut?: string;
  onEditing?: (editing: boolean) => void;
  onViewDraft?: (mask: number) => void;
};

type Opening = "loading" | "unavailable" | { mask: number; text: string | null; show?: boolean };

export function Feedback({ id, version, initial, backupNote, compact = false, shortcut: suppliedShortcut, onEditing, onViewDraft }: Props) {
  const orphanKey = id + ":" + (version ?? "final");
  const orphan = orphans.get(orphanKey);
  const [pillShortcut, setPillShortcut] = useState("");
  const shortcut = suppliedShortcut ?? pillShortcut;
  const [rating, setRating] = useState(orphan ?? initial);
  const [opening, setOpening] = useState<Opening>();
  const [editing, setEditing] = useState(!!orphan);
  const [prompt, setPrompt] = useState(false);
  const [replacement, setReplacement] = useState<{ prior: Rating; purpose: "rating" | "submit" }>();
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
  const queued = useRef<QueuedFeedback | null>(null);
  const needsDecision = useRef(false);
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
    if (!needsDecision.current) setStatus("Unsaved");
    guard(id, true);
  }

  async function save(purpose: "draft" | "rating" | "submit" = "draft", confirmed?: Rating): Promise<void> {
    const next = draft.current;
    if (!next || !currentEpoch()) return;
    if (purpose === "draft") {
      const action = draftAction(next, saved.current, queued.current, needsDecision.current, mounted.current);
      if (action === "skip") return writes.current ?? undefined;
      if (action === "wait") {
        await writes.current;
        return save();
      }
    } else needsDecision.current = false;
    const backedUp = purpose === "draft" || (purpose === "rating" && (next.note !== (saved.current?.note ?? "") || next.attachments !== saved.current?.attachments || !!local.current));
    if (purpose === "submit") submitted.current = false;
    queued.current = { next, localOnly: purpose === "draft" };
    setStatus("Saving…");
    // Invoke immediately on a thumb click. Serialize only overlapping writes.
    const write = () => api.feedback(id, next, purpose,
      purpose === "draft" ? undefined : confirmed ?? committed.current);
    const request = writes.current ? writes.current.then(write) : write();
    const finish = (ok: boolean) => {
      if (ok) {
        if (purpose === "submit") {
          rememberBackup(null);
          committed.current = next;
          submitted.current = true;
        }
        if (purpose === "rating") committed.current = { note: "", ...committed.current, version: next.version, helpful: next.helpful };
        if (backedUp) rememberBackup(next);
        saved.current = next;
        orphans.delete(orphanKey);
      }
      if (writes.current !== active) return;
      queued.current = null;
      writes.current = null;
      needsDecision.current = !ok && purpose !== "draft";
      if (draft.current !== next && !needsDecision.current) return;
      if (ok && !uploading.current && (purpose === "submit" || (purpose === "rating" && !local.current && !next.note && !next.attachments?.length))) guard(id, false);
      setStatus(ok ? (backedUp ? "Draft saved locally" : "Saved") : "Save failed");
    };
    const active = request.then(prior => {
      if (!prior || purpose === "draft") return finish(true);
      if (writes.current !== active) return;
      queued.current = null;
      writes.current = null;
      needsDecision.current = true;
      setPrompt(false);
      setReplacement({ prior, purpose });
      setStatus("Unsaved");
    }, () => finish(false));
    writes.current = active;
    return writes.current;
  }

  async function edit(vote?: boolean) {
    let mask = draft.current?.version ?? version;
    if (!editing) {
      // Pin the row while checking for a backup created in the other window.
      // Never fetch the result on the delivery path or expose a second editor.
      setOpening("loading");
      onEditing?.(true);
      try {
        const item = await api.feedbackResult(id);
        if (!mounted.current) return;
        if (item.id !== id) throw new Error("Result unavailable");
        const target = reviewFeedback(item, version);
        if (target.version === null) throw new Error("Version unavailable");
        if (target.conflict !== undefined) {
          setOpening({ mask: target.conflict, text: item.variants[target.conflict] });
          return;
        }
        mask = target.version;
        rememberBackup(target.draft);
        draft.current = saved.current = committed.current = target.rated;
        setRating(target.rated);
        setOpening(undefined);
      } catch {
        if (mounted.current) setOpening("unavailable");
        return;
      }
    }
    // A resumed draft is not a vote. A pending vote does count, so a quick
    // reversal queues behind it even when it matches the last saved rating.
    const rated = queued.current && !queued.current.localOnly ? queued.current.next : committed.current;
    const { next, saveVote } = feedbackEdit(rated, editing ? draft.current : local.current, mask, vote);
    if (!next) { close(); return; }
    if (next !== draft.current) change(next);
    if (saveVote) void save("rating");
    if (!next.helpful && compact) void api.settings().then(settings => {
      setPillShortcut(keyboard.display(settings.hotkeys.dictate));
    }).catch(() => setPillShortcut(""));
    setEditing(true);
    setPrompt(false);
    textarea.current?.focus();
  }

  async function done(confirmed?: Rating) {
    if (uploading.current) return;
    // Closing an untouched rating does not submit an empty note or clear a draft.
    if (!draft.current?.note && !draft.current?.attachments?.length && !local.current) {
      await writes.current;
      if (saved.current === draft.current) { close(); return; }
    }
    await save("submit", confirmed);
    if (!submitted.current || saved.current !== draft.current || queued.current) return;
    close();
  }

  async function keepLocal() {
    if (status === "Save failed") needsDecision.current = false;
    await save();
    if (mounted.current && !needsDecision.current && !writes.current && saved.current === draft.current) close();
  }

  function cancelReplacement() {
    needsDecision.current = false;
    setReplacement(undefined);
    if (draft.current?.note || draft.current?.attachments?.length || local.current) {
      // React enables the textarea when it removes the confirmation.
      requestAnimationFrame(() => textarea.current?.focus());
    } else close();
  }

  async function discard() {
    const current = draft.current;
    if (!current || uploading.current) return;
    await writes.current;
    try {
      await api.discardDraft(id, local.current);
      if (draft.current !== current) return;
      rememberBackup(null);
      saved.current = committed.current;
      close();
    } catch { setStatus("Save failed"); }
  }

  function close() {
    needsDecision.current = false;
    draft.current = saved.current;
    setRating(saved.current);
    setStatus("Saved");
    setFileError("");
    orphans.delete(orphanKey);
    guard(id, false);
    setPrompt(false);
    setReplacement(undefined);
    setOpening(undefined);
    setEditing(false);
    onEditing?.(false);
  }

  const backup = useEffectEvent(() => {
    // A pending vote or submission can still ask for confirmation. A timer
    // or blur must not enqueue a newer write that supersedes its reply.
    if (!replacement && !writes.current) void save();
  });
  const leave = useEffectEvent(() => {
    if (choosing.current || replacement) return;
    if (pending.has(id)) {
      setPrompt(true);
      backup();
    } else if (compact) close();
  });

  // After unmount no editor can retry or discard, so hand the draft to
  // `orphans` and drop the guard once the last save and upload have settled.
  function release() {
    if (!currentEpoch() || mounted.current || uploading.current) return;
    if (draft.current && draft.current !== saved.current) orphans.set(orphanKey, draft.current);
    guard(id, false);
  }
  const adopt = useEffectEvent(() => {
    if (!orphans.delete(orphanKey)) return;
    guard(id, true);
    onEditing?.(true);
  });
  const abandon = useEffectEvent(() => {
    if (!currentEpoch()) {
      // Sign-out cleared both native guards. Never retain this profile's drafts.
      pending.clear();
      orphans.clear();
    } else if (pending.has(id)) void save().then(release);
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
    if (opening || editing || pending.has(id)) return;
    rememberBackup(backupNote);
    draft.current = committed.current = saved.current = initial;
    setRating(initial);
  }, [initial, backupNote]);

  useEffect(() => {
    let revision = 0;
    receive.set(id, async (next, purpose) => {
      if (opening || (editing && purpose !== "discard")) return;
      const request = ++revision;
      if (compact && !editing && next) {
        // Native saves resolve the pill's implicit final version to a number.
        // Refresh only on an actual edit, and ignore out-of-order responses.
        try {
          const item = await api.feedbackResult(id);
          if (request !== revision || item.id !== id) return;
          next = reviewFeedback(item).rated;
        } catch { return; }
      } else if (next && next.version !== (version ?? draft.current?.version)) {
        next = null;
      }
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
    return () => { revision++; receive.delete(id); };
  }, [id, opening, editing, compact, version]);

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
    return () => {
      clearInterval(timer);
      input?.removeEventListener("cancel", cancelled);
      void closing.then(off => off());
      backup();
    };
  }, [editing, id]);

  const dismissible = editing || (compact && !!opening && opening !== "loading");
  useEffect(() => {
    if (!dismissible) return;
    const outside = (event: MouseEvent) => {
      if (root.current?.contains(event.target as Node)) return;
      if (compact && event.target instanceof Element && event.target.closest(".pill.formatting")) return;
      leave();
    };
    window.addEventListener("blur", leave);
    document.addEventListener("click", outside, true);
    return () => {
      window.removeEventListener("blur", leave);
      document.removeEventListener("click", outside, true);
    };
  }, [dismissible, compact]);

  async function attach(files: File[]) {
    if (!files.length || uploading.current) return;
    uploading.current = true;
    setAttaching(true);
    guard(id, true);
    setFileError("");
    for (const file of files) {
      try {
        const attachment = await api.attach(id, file, draft.current?.version);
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

  if (opening) return <div ref={root} className={compact ? "feedback-compact" : "feedback-history"}>
    <div className="feedback-note" role="status">
      {opening === "loading" ? "Checking draft…" : <>
        <div className="feedback-actions">
          <button autoFocus onClick={close}>Close</button>
          {typeof opening === "object" && !opening.show && <button onClick={() => {
            if (!onViewDraft) setOpening({ ...opening, show: true });
            else { close(); onViewDraft(opening.mask); }
          }}>View draft version</button>}
        </div>
        {opening === "unavailable" ? "Result unavailable. Check History." :
          <div className="result-comparison">
            {opening.show ? <><strong>Draft version</strong><p>{opening.text ?? "Version unavailable."}</p></> :
              "This result has a draft on another version. "}
            Finish the draft in History first.
          </div>}
      </>}
    </div>
  </div>;

  return <div ref={root} className={compact ? "feedback-compact" : "feedback-history"}>
    <div className="feedback" role="group" aria-label="Rate this result">
      {(rating || resumable) && !editing && !compact && <button onClick={() => edit()}>
        {resumable ? "Resume draft" : rating?.note || rating?.attachments?.length ? "Edit note" : "Add note"}
      </button>}
      {[true, false].map(helpful => {
        const label = helpful ? "Helpful" : "Needs work";
        return <button key={String(helpful)} title={label} aria-label={label}
          disabled={!!replacement} aria-pressed={rating?.helpful === helpful} onClick={() => edit(helpful)}>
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
      {!rating.helpful && <label className="correction-hint">
        Optional correction or explanation{shortcut && <> · Hold <kbd>{shortcut}</kbd> to dictate</>}
      </label>}
      <textarea autoFocus disabled={!!replacement} ref={textarea} rows={3} aria-label="Feedback note" value={rating.note}
        placeholder={rating.helpful ? "What did Duma get right?" : "What should Duma have written, or what went wrong?"}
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
        <button title="Attach files" aria-label="Attach files" disabled={attaching || !!replacement}
          onClick={() => { choosing.current = true; chooser.current?.click(); }}>
          <svg aria-hidden="true" width="16" height="16" viewBox="0 0 24 24" fill="none"
            stroke="currentColor" strokeWidth="1.8" strokeLinecap="round">
            <path d="M21 11 12 20a6 6 0 0 1-8.5-8.5l10-10a4 4 0 0 1 5.7 5.7l-10 10a2 2 0 1 1-2.8-2.8L16 5"/>
          </svg>
        </button>
        <small role="status" className={status === "Save failed" ? "feedback-error" : ""}>
          {attaching ? "Attaching…" : status}
        </small>
        <button disabled={attaching || !!replacement} onClick={() => void done()}>{status === "Save failed" ? "Retry" : "Done"}</button>
      </div>
      {replacement && <div className="feedback-prompt" role="alertdialog" aria-label="Replace saved feedback?"
        onKeyDown={event => { if (event.key === "Escape") cancelReplacement(); }}>
        <strong>Replace saved feedback?</strong>
        <span>This result already has a {replacement.prior.helpful ? "positive" : "negative"} rating. Replacing it removes the saved note and any attachments.</span>
        <div className="feedback-actions">
          <button autoFocus onClick={cancelReplacement}>Keep saved</button>
          <button disabled={attaching} onClick={() => {
            setReplacement(undefined);
            if (replacement.purpose === "submit") void done(replacement.prior);
            else void save("rating", replacement.prior);
          }}>Replace</button>
        </div>
      </div>}
      {prompt && <div className="feedback-prompt" role="alertdialog" aria-label="Finish feedback?">
        <strong>{status === "Save failed" ? "Couldn’t save feedback" : "Finish feedback?"}</strong>
        <div className="feedback-actions">
          {status === "Save failed" && <button onClick={discard}>Discard</button>}
          <button onClick={() => { setPrompt(false); textarea.current?.focus(); }}>Keep editing</button>
          <button onClick={keepLocal} disabled={attaching}>Keep local</button>
          <button onClick={() => void done()} disabled={attaching}>{status === "Save failed" ? "Retry" : "Done"}</button>
        </div>
      </div>}
    </div>}
  </div>;
}
