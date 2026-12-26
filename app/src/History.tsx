import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { markMath, proseDiff } from "./proseDiff";
import { hasTimestamp, historyPage, missingSelections } from "./historyPage";
import { Feedback } from "./Feedback";
import { isListening, reviewFeedback, reviewTarget, viewedVersion } from "./review";
import { listen } from "@tauri-apps/api/event";
import logo from "../src-tauri/icons/128x128.png";
import { api, onUiEvent, type HistoryItem } from "./api";

export type Page = "history" | "dictionary" | "settings";

const paths = {
  dictionary: "M12 6Q7 3 2 5v14q5-2 10 1 5-3 10-1V5q-5-2-10 1v14M5 9l4 .5M5 13l4 .5",
  history: "M3 10v4m4.5-8v12M12 3v18m4.5-15v12M21 10v4",
  settings: "M10 2h4l.6 2.5 2 .8 2.2-1.2 2.9 2.9-1.3 2.3.8 1.9 2 .6v3.5l-2 .6-.8 1.9 1.3 2.2-2.9 2.9-2.2-1.2-2 .8-.6 2h-4l-.6-2-2-.8-2.2 1.2L2.3 20l1.3-2.2-.8-1.9-2-.6v-3.5l2-.6.8-1.9L2.3 7l2.9-2.9 2.2 1.2 2-.8Z M15.7 13.3a3.7 3.7 0 1 1-7.4 0 3.7 3.7 0 1 1 7.4 0",
  copy: "M9 8h10a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H9a2 2 0 0 1-2-2V10a2 2 0 0 1 2-2ZM16 5V4a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v11a2 2 0 0 0 2 2",
  check: "m4 12 5 5L20 6",
  play: "M7 4v16l13-8Z",
  stop: "M5 5h14v14H5Z",
};

function Icon({ name }: { name: keyof typeof paths }) {
  return <svg aria-hidden="true" width="18" height="18" viewBox={name === "settings" ? "-1 0 26 27" : "0 0 24 24"}
    fill={name === "play" || name === "stop" ? "currentColor" : "none"} stroke="currentColor"
    strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round"><path d={paths[name]} /></svg>;
}

export function Sidebar({ page, change, disabled, signedIn }: {
  page: Page; change: (page: Page) => void; disabled: boolean; signedIn: boolean;
}) {
  return <nav aria-label="Duma">
    <div className="brand"><img src={logo} alt="" width="30" height="30" /><span>Duma</span></div>
    {(["history", "dictionary", "settings"] as const).map(key => {
      const label = key[0].toUpperCase() + key.slice(1);
      return <button key={key} aria-label={label} title={label} aria-current={page === key ? "page" : undefined}
        disabled={disabled || (!signedIn && key !== "settings")} onClick={() => change(key)}>
        <Icon name={key} /><span>{label}</span>
      </button>;
    })}
  </nav>;
}

const time = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" });
const day = new Intl.DateTimeFormat(undefined, { month: "long", day: "numeric", year: "numeric" });

function dateLabel(date: Date) {
  const now = new Date();
  if (date.toDateString() === now.toDateString()) return "Today";
  now.setDate(now.getDate() - 1);
  return date.toDateString() === now.toDateString() ? "Yesterday" : day.format(date);
}

function duration(ms: number) {
  const seconds = Math.max(1, Math.round(ms / 1000));
  return Math.floor(seconds / 60) + ":" + String(seconds % 60).padStart(2, "0");
}

type RetryMode = Parameters<typeof api.retry>[1];
type Retrying = { id: string; mode: RetryMode };

function HistoryRow({ item, pinned, shortcut, original, loading, active, copied, play, copy, retry, retrying, retryError, refresh, sourceVisible }: {
  item: HistoryItem; pinned: Set<string>; shortcut: string; original?: string; loading: boolean; active: boolean; copied: boolean;
  sourceVisible: boolean; refresh: () => Promise<void>; play: (id: string) => void; copy: typeof api.copy;
  retry: (id: string, mode: RetryMode) => void; retrying?: Retrying; retryError?: string;
}) {
  const [view, setView] = useState("final");
  const [preview, setPreview] = useState<number>();
  const open = preview !== undefined;
  const prepared = item.variants.length - 1;
  const preferred = item.selected ?? prepared;
  const [reviewing, setReviewing] = useState<number>();
  const chosen = reviewing ?? preview ?? preferred;
  const raw = !!item.stages.length && chosen === 0;
  const alternative = chosen !== prepared;
  const [saving, setSaving] = useState(false);
  const [saveFailed, setSaveFailed] = useState(false);
  const [expanded, setExpanded] = useState(false);
  const [long, setLong] = useState(false);
  const body = useRef<HTMLDivElement>(null);
  const math = item.action === "solve_math";
  const spell = item.action === "spell_check" || math;
  const final = item.outcome === "unchanged" ? original ?? "" : item.variants[chosen] ?? item.text;
  const stopped = item.outcome === "cancelled" || item.outcome === "interrupted";
  const transcriptOnly = !spell && (stopped || !!item.failure);
  const changed = !stopped && !item.failure && original != null && original !== final;
  const source = (transcriptOnly || raw || view === "original") && original != null;
  const finalSide = alternative ? "version" : "final";
  const { version, rated, draft, conflict } = reviewFeedback(item, viewedVersion(item, chosen, source));
  const otherVersion = conflict ?? (!rated && item.feedback ? item.feedback.version ?? prepared : undefined);
  function viewVersion(mask: number) {
    const target = reviewTarget(item, mask);
    setSaveFailed(false);
    setPreview(target.preview);
    setView(target.view);
  }
  const copyLabel = source ? "Copy original text" : "Copy final text";

  const parts = useMemo(() => {
    if (!changed || (view !== "inline" && view !== "split")) return [];
    const diff = proseDiff(original, final);
    // Solve math is all Math Mode; other runs mark only the inserted answers.
    return math ? diff.map(part => part.added || part.removed ? { ...part, math } : part)
      : markMath(diff, alternative ? [] : item.math_ranges ?? []);
  }, [changed, original, final, math, item.math_ranges, alternative, view]);

  useEffect(() => {
    const element = body.current;
    if (!element) return;
    const observer = new ResizeObserver(() => {
      if (!expanded) setLong(element.scrollHeight > element.clientHeight + 1);
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, [expanded, view, raw, original, final]);

  async function saveChoice() {
    setSaving(true);
    setSaveFailed(false);
    try {
      await api.setVersion(item.id, { edits: chosen });
      await refresh();
      setPreview(undefined);
      setView("final");
      setExpanded(false);
    } catch {
      setSaveFailed(true);
    } finally {
      setSaving(false);
    }
  }

  function highlight(side: "before" | "after" | "both") {
    return parts.map((part, i) => {
      const style = [part.rewrite && side === "both" && "rewrite", part.math && "math"].filter(Boolean).join(" ") || undefined;
      if (part.removed) return side === "after" ? null : <del key={i} className={style}>{part.value}</del>;
      if (part.added) return side === "before" ? null : <ins key={i} className={style}>{part.value}</ins>;
      return part.value;
    });
  }

  function copyClick(fromOriginal: boolean) {
    const text = fromOriginal ? original : final;
    if (text && !window.getSelection()?.toString()) void copy(item.id, fromOriginal ? "original" : finalSide, text);
  }

  const retryMode = retrying?.id === item.id ? retrying.mode : undefined;
  const editing = reviewing !== undefined;
  const keepMounted = editing || open || expanded || active || !!retryMode || view !== "final";
  useEffect(() => {
    if (!keepMounted) return;
    pinned.add(item.id);
    return () => { pinned.delete(item.id); };
  }, [item.id, pinned, keepMounted]);

  const recover = item.outcome === "failed" || item.outcome === "interrupted";
  const textRetry = item.text_retry;
  const canRetry = !!textRetry || item.has_audio;
  const versions = item.outcome === "retried" ? item.can_choose_retry :
    (!!item.stages.length || item.selected == null) && !item.failure && !stopped && item.outcome !== "unchanged";
  const hasDetails = versions || item.timings.length > 0 || (!recover && canRetry);
  return <article id={item.id} aria-busy={!!retryMode}>
    <div className="meta">
      <strong>{math ? "Solve math" : spell ? "Spell check" : "Dictation"}</strong>
      <time dateTime={item.started_at}>{time.format(new Date(item.started_at))}</time>
      <span>{item.app}</span>
      {item.has_audio && <button className="play" aria-label={active ? "Stop playback" : "Play recording"}
        aria-pressed={active} onClick={() => play(item.id)}>
        <Icon name={active ? "stop" : "play"} />{duration(item.duration_ms)}
      </button>}
      {changed && !raw && <select aria-label="Comparison view" value={view} disabled={editing}
        onChange={event => { setView(event.target.value); setExpanded(false); }}>
        <option value="inline">Inline diff</option>
        <option value="split">Side by side</option>
        <option value="original">Original</option>
        <option value="final">Final text</option>
      </select>}
      {(final || (transcriptOnly && original)) && <button className="copy" title={copyLabel} aria-label={copied ? "Copied" : copyLabel}
        onClick={() => copy(item.id, source ? "original" : finalSide, source ? original : final)}>
        <Icon name={copied ? "check" : "copy"} />
      </button>}
    </div>
    {stopped && <div className="failed-run">
      <strong>{item.outcome === "cancelled" ? "Cancelled" : "Interrupted"}</strong>
      {item.outcome === "interrupted" && item.has_audio && "The recording may be incomplete."}
    </div>}
    {item.failure && <div className="failed-run">
      <strong>{math ? "Not solved" : spell ? "Not checked" : "Dictation failed"}</strong> {item.failure}
    </div>}
    {((!item.failure && !stopped) || !!original) && <div ref={body} className={expanded ? "comparison" : "comparison clipped"}>
      {transcriptOnly ? <p title={copyLabel} onClick={() => copyClick(true)}>{original}</p> : item.failure ? <p>{original}</p> : changed && !raw && view === "split" ? <div className="split">
        <div><small>{spell ? "Selection" : "Transcript"}</small>
          <p title="Copy original text" onClick={() => copyClick(true)}>{highlight("before")}</p></div>
        <div><small>{math ? "Solved" : spell ? "Corrected" : "Final"}</small>
          <p title="Copy final text" onClick={() => copyClick(false)}>{highlight("after")}</p></div>
      </div> : <p title={copyLabel} onClick={() => copyClick(source)}>
        {changed && !raw && view === "inline" ? highlight("both") : source ? original : final}
      </p>}
    </div>}
    {(long || expanded) && <button className="expand" aria-expanded={expanded}
      onClick={() => setExpanded(!expanded)}>{expanded ? "Show less" : "Show more"}</button>}
    <div className="result-footer">
      <small>
        {hasDetails && <button className="versions-toggle" aria-expanded={open} disabled={saving || editing}
          onClick={() => {
            setPreview(open ? undefined : preferred);
            if (view === "original") setView("final");
            setSaveFailed(false);
          }}>{open ? "Hide details" : "Details"}</button>}
        {retryMode && <span role="status">Retrying…</span>}
        {!open && item.selected != null && (alternative || item.outcome === "retried") &&
          <span>Preferred · {raw ? (spell ? "Selection" : "Transcript") : item.stages.filter((_, i) => chosen & (1 << i)).join(" + ") || "Retry"}</span>}
        {sourceVisible && item.source_run_id && <button className="versions-toggle"
          onClick={() => document.getElementById(item.source_run_id!)?.scrollIntoView({ block: "center" })}>
          Source result
        </button>}
        {otherVersion !== undefined && item.variants[otherVersion]?.trim() &&
          <button className="versions-toggle" disabled={saving || editing} onClick={() => viewVersion(otherVersion)}>
            {conflict !== undefined ? "View draft version" : "View rated version"}
          </button>}
        {retryError && <span className="error" role="alert">{retryError}</span>}
        {saveFailed && <span className="error" role="alert">Couldn’t save this change. Try again.</span>}
        {!canRetry && (recover || stopped || open) && (!spell || (!original && !loading)) && <span>
          {spell ? "No saved selection available." : "No complete transcript or recording on this device."}
        </span>}
        {item.failure || stopped ? null :
          item.outcome === "retried" ? "Retry · Ready to copy" :
          original == null ? (loading ? "Loading selection…" : "Original unavailable") :
          original === item.text && !alternative ? "No changes" : null}
        {item.polish && <span>{{
          completed: "AI polish completed",
          timeout: "Local cleanup · AI polish timed out",
          failed: "Local cleanup · AI polish failed",
          rejected: "Local cleanup · AI edit may have changed the meaning",
        }[item.polish]}</span>}
        {item.outcome === "unverified" && <span>Paste sent · unverified</span>}
        {item.outcome === "not_pasted" && <span className="error">Not pasted · Click the text to copy</span>}
      </small>
      {version === null ? <small>Feedback unavailable for this version.</small> :
        conflict !== undefined && reviewing === undefined ? <small>Finish the draft on its version first.</small> :
        <Feedback key={version ?? "attempt"} id={item.id} version={version} initial={rated} backupNote={draft} shortcut={shortcut}
          onViewDraft={viewVersion} onEditing={open => {
            setReviewing(open ? chosen : undefined);
            if (!open) void refresh();
          }} />}
    </div>
    {open && versions && <div className="versions">
      {!!item.stages.length && <fieldset disabled={saving || editing}>
        <legend>Include changes</legend>
        {item.stages.map((name, index) => {
          const bit = 1 << index;
          const next = chosen ^ bit;
          const depends = item.variants[next] == null;
          return <label key={name}>
            <input type="checkbox" checked={!!(chosen & bit)}
              disabled={depends && !(chosen & bit)}
              onChange={() => {
                // Reset dependent later changes only if the exact combination is unavailable.
                let mask = next;
                while (mask && item.variants[mask] == null) mask ^= 1 << (31 - Math.clz32(mask));
                setSaveFailed(false);
                setPreview(mask);
                setView("final");
              }} />
            {name}
          </label>;
        })}
      </fieldset>}
      {item.stages.some((_, i) => !(chosen & (1 << i)) && item.variants[chosen | (1 << i)] == null) &&
        <small>Also removed {item.stages.filter((_, i) => !(chosen & (1 << i)) && item.variants[chosen | (1 << i)] == null).join(" and ")}. Restore the earlier change to include it.</small>}
      <div className="row">
        <small aria-live="polite">{item.selected === chosen ? "Preferred version" : "Preview for History and Paste last"}</small>
        <button disabled={saving || editing || item.selected === chosen || !final.trim()} onClick={saveChoice}>
          {saving ? "Saving…" : "Use this version"}
        </button>
      </div>
    </div>}
    {canRetry && (recover || open) && <div className="versions">
      <fieldset disabled={!!retrying}>
        <legend>Retry with current settings</legend>
        {textRetry && <button className="retry" onClick={() => retry(item.id, textRetry)}>
          {textRetry === "spell_check" ? "Retry spell check" : "Retry polish"}
        </button>}
        {item.has_audio && <button className="retry" onClick={() => retry(item.id, "full")}>Retry from audio</button>}
      </fieldset>
      <small>Uses paid AI. Saves a separate result here without pasting.</small>
      {spell && !original && <small>Checks your account for the saved selection first. No AI call if unavailable.</small>}
      {!spell && <small>{!item.has_audio ? "Audio retry needs the recording on the original device." :
        textRetry ? "Only Retry from audio sends the recording." : "No complete transcript. This sends the saved recording."}</small>}
    </div>}
    {open && item.timings.length > 0 && <dl className="timing">{item.timings.map(([name, ms]) =>
      <div key={name}><dt>{name}</dt><dd>{ms < 1000 ? ms + " ms" : (ms / 1000).toFixed(2) + " s"}</dd></div>
    )}</dl>}
  </article>;
}

export function History({ shortcut, warning, openSettings }: {
  shortcut: string; warning: boolean; openSettings: () => void;
}) {
  const [items, setItems] = useState<HistoryItem[] | null>(null);
  const [filter, setFilter] = useState("all");
  const visible = items?.filter(item => filter === "all" || item.outcome === filter);
  const limit = useRef(100);
  const [pinned] = useState(() => new Set<string>());
  const [hasOlder, setHasOlder] = useState(false);
  const [failed, setFailed] = useState(false);
  const [earlier, setEarlier] = useState<Record<string, string>>({});
  const [inputStatus, setInputStatus] = useState<"loading" | "failed" | "ready">("ready");
  const [inputRetry, retryInputs] = useState(0);
  const [copied, setCopied] = useState("");
  const [retrying, setRetrying] = useState<Retrying>();
  const [retryError, setRetryError] = useState<{ id: string; text: string }>();
  const [playing, setPlaying] = useState("");
  const [error, setError] = useState("");
  const copyTimer = useRef<number>(undefined);
  const player = useRef<HTMLAudioElement | null>(null);
  const missing = useMemo(() => missingSelections(items), [items]);
  useEffect(() => {
    if (!missing) return;
    const ids = missing.split(",").filter(id => !Object.hasOwn(earlier, id));
    if (!ids.length) {
      setInputStatus("ready");
      return;
    }
    let active = true;
    setInputStatus("loading");
    void api.spellInputs(ids).then(inputs => {
      if (!active) return;
      setEarlier(previous => ({ ...previous, ...inputs }));
      setInputStatus("ready");
    }, () => {
      if (active) setInputStatus("failed");
    });
    return () => { active = false; };
  }, [missing, inputRetry]);

  const loadId = useRef(0);
  const load = useCallback(async (updatedId?: string) => {
    const request = ++loadId.current;
    try {
      const count = limit.current;
      const rows = await api.recent(count + 1);
      // Refresh an edited row beyond this page when possible. If unavailable,
      // historyPage keeps the pinned copy alongside the new results.
      let updated: HistoryItem | undefined;
      if (updatedId && rows.length > count && !rows.some(row => row.id === updatedId && hasTimestamp(row))) {
        const result = await api.feedbackResult(updatedId).catch(() => null);
        if (result?.id === updatedId) updated = result;
      }
      if (request !== loadId.current || count !== limit.current) return;
      setHasOlder(rows.length > count);
      const keep = new Set(pinned);
      setItems(previous => historyPage(rows, count, previous, keep, updated));
      setFailed(false);
    } catch {
      if (request === loadId.current) setFailed(true);
    }
  }, [pinned]);

  const stop = useCallback(() => {
    const audio = player.current;
    if (!audio) return;
    player.current = null;
    audio.pause();
    if (audio.src) URL.revokeObjectURL(audio.src);
    setPlaying("");
  }, []);

  useEffect(() => {
    const refresh = () => { void load(); };
    refresh();
    window.addEventListener("focus", refresh);
    const synced = listen("duma://synced", refresh);
    const close = listen("duma://close", stop);
    const events = onUiEvent(event => {
      if (document.hasFocus() && (event.type === "done" || event.type === "idle" || event.type === "message" ||
          (event.type === "secondary" && !event.working))) void load();
      if (isListening(event)) stop();
    });
    return () => {
      stop();
      clearTimeout(copyTimer.current);
      window.removeEventListener("focus", refresh);
      void synced.then(unlisten => unlisten());
      void close.then(unlisten => unlisten());
      void events.then(unlisten => unlisten());
    };
  }, [load, stop]);

  async function retry(id: string, mode: RetryMode) {
    if (retrying) return;
    stop();
    setRetryError(undefined);
    setRetrying({ id, mode });
    try {
      const result = await api.retry(id, mode);
      setFilter("all");
      await load();
      requestAnimationFrame(() => document.getElementById(result)?.scrollIntoView({ block: "center" }));
    } catch (cause) {
      setRetryError({ id, text: typeof cause === "string" ? cause : "Couldn’t retry this result." });
    } finally {
      setRetrying(undefined);
    }
  }

  async function play(id: string) {
    stop();
    setError("");
    if (playing === id) return;
    const audio = new Audio();
    player.current = audio;
    setPlaying(id);
    try {
      const data = await api.audio(id);
      if (player.current !== audio) return;
      audio.src = URL.createObjectURL(new Blob([data], { type: "audio/wav" }));
      audio.onended = () => { if (player.current === audio) stop(); };
      await audio.play();
    } catch {
      if (player.current !== audio) return;
      stop();
      setError("Couldn’t play this recording. Check that the audio file is still available.");
    }
  }

  async function copy(id: string, side: "original" | "final" | "version", text: string) {
    setError("");
    try {
      await api.copy(id, side, text);
      setCopied(id);
      clearTimeout(copyTimer.current);
      copyTimer.current = window.setTimeout(() => setCopied(""), 1600);
    } catch {
      setError("Couldn’t copy. Select the text and copy it manually.");
    }
  }

  return <main className="history">
    <header className="row">
      <h1>History</h1>
      {!!items?.length && <select aria-label="Filter history" value={filter} onChange={event => { stop(); setFilter(event.target.value); }}>
        <option value="all">All attempts</option>
        <option value="failed">Failed</option>
        <option value="interrupted">Interrupted</option>
        <option value="cancelled">Cancelled</option>
      </select>}
      {warning ? <button onClick={openSettings}>Check settings</button>
        : !!items?.length && shortcut && <small>Hold <kbd>{shortcut}</kbd> to dictate</small>}
    </header>
    {failed && <div role="alert" className="row error">Couldn’t load recent history. <button onClick={() => void load()}>Retry</button></div>}
    {missing && inputStatus === "failed" && <div role="alert" className="row error">Couldn’t retrieve earlier selections. <button onClick={() => retryInputs(n => n + 1)}>Retry</button></div>}
    {error && <p className="error" role="alert">{error}</p>}
    {!failed && !items && <small>Loading history…</small>}
    {items?.length === 0 && <div className="empty">
      <Icon name="history" />
      {!warning && shortcut ? <>
        <h2>Try your first dictation</h2>
        <p>Click in a text field. Hold <kbd>{shortcut}</kbd> while you speak, then release to paste.</p>
        {shortcut === "Fn" && <small>For hands-free, double-tap <kbd>Fn</kbd>. Tap it again to finish.</small>}
      </> : <>
        <h2>Your dictations, spell checks and math will appear here</h2>
        {warning && <p>Open Settings to finish setup.</p>}
      </>}
    </div>}
    {!!items?.length && !visible?.length && <p>No matching attempts in the loaded history.</p>}
    {visible?.map((item, index) => {
      const date = new Date(item.started_at);
      const newDay = !index || new Date(visible[index - 1].started_at).toDateString() !== date.toDateString();
      return <div key={item.id}>
        {newDay && <h2>{dateLabel(date)}</h2>}
        <HistoryRow pinned={pinned} shortcut={shortcut} sourceVisible={!!item.source_run_id && visible.some(row => row.id === item.source_run_id)} refresh={() => load(item.id)} item={item} original={item.original ?? earlier[item.id]}
          loading={item.action === "spell_check" && inputStatus === "loading"}
          copied={copied === item.id} active={playing === item.id} play={play} copy={copy} retry={retry} retrying={retrying}
          retryError={retryError?.id === item.id ? retryError.text : undefined} />
      </div>;
    })}
    {hasOlder && <button onClick={() => { limit.current += 100; void load(); }}>Load older</button>}
  </main>;
}
