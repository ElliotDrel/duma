import { memo, useCallback, useEffect, useRef, useState } from "react";
import { diffWordsWithSpace } from "diff";
import { listen } from "@tauri-apps/api/event";
import logo from "../src-tauri/icons/128x128.png";
import { api, onUiEvent, type HistoryItem } from "./api";

export type Page = "history" | "settings";

const paths = {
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
    {(["history", "settings"] as const).map(key => {
      const label = key === "settings" ? "Settings" : "History";
      return <button key={key} aria-label={label} title={label} aria-current={page === key ? "page" : undefined}
        disabled={disabled || (!signedIn && key === "history")} onClick={() => change(key)}>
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

const Comparison = memo(function Comparison({ original, final, spell }: {
  original?: string; final: string; spell: boolean;
}) {
  if (original == null) return final ? <p>{final}</p> : null;
  if (original === final) return <><p>{final}</p><small>No changes</small></>;

  // Bound work for long rewrites. Both texts stay readable even without fine-grained highlights.
  const parts = diffWordsWithSpace(original, final, { maxEditLength: 400, timeout: 25 });
  return <div className="comparison">
    <small>{spell ? "Selection" : "Transcript"}</small>
    <p>{parts?.map((part, i) => part.added ? null : part.removed
      ? <del key={i}>{part.value}</del> : part.value) ?? <del>{original}</del>}</p>
    <small>{spell ? "Corrected" : "Final"}</small>
    <p>{parts?.map((part, i) => part.removed ? null : part.added
      ? <ins key={i}>{part.value}</ins> : part.value) ?? <ins>{final}</ins>}</p>
  </div>;
});

export function History({ shortcut, warning, openSettings }: {
  shortcut: string; warning: boolean; openSettings: () => void;
}) {
  const [items, setItems] = useState<HistoryItem[] | null>(null);
  const [failed, setFailed] = useState(false);
  const [earlier, setEarlier] = useState<Record<string, string> | null>(null);
  const [offline, setOffline] = useState(false);
  const [copied, setCopied] = useState("");
  const [playing, setPlaying] = useState("");
  const [error, setError] = useState("");
  const copyTimer = useRef<number>(undefined);
  const player = useRef<HTMLAudioElement | null>(null);
  const needsInputs = items?.some(item => item.action === "spell_check" && item.original == null);
  const loadInputs = useCallback(async () => {
    setOffline(false);
    try {
      setEarlier(await api.spellInputs());
    } catch {
      setOffline(true);
    }
  }, []);

  useEffect(() => {
    if (needsInputs) void loadInputs();
  }, [needsInputs, loadInputs]);

  const load = useCallback(async () => {
    try {
      setItems((await api.recent()).filter(item => Number.isFinite(Date.parse(item.started_at))));
      setFailed(false);
    } catch {
      setFailed(true);
    }
  }, []);

  const stop = useCallback(() => {
    const audio = player.current;
    if (!audio) return;
    player.current = null;
    audio.pause();
    if (audio.src) URL.revokeObjectURL(audio.src);
    setPlaying("");
  }, []);

  useEffect(() => {
    void load();
    window.addEventListener("focus", load);
    const close = listen("duma://close", stop);
    const events = onUiEvent(event => {
      if ((event.type === "done" || event.type === "message") && document.hasFocus()) void load();
      if (event.type === "listening" || event.type === "hands_free") stop();
    });
    return () => {
      stop();
      clearTimeout(copyTimer.current);
      window.removeEventListener("focus", load);
      void close.then(unlisten => unlisten());
      void events.then(unlisten => unlisten());
    };
  }, [load, stop]);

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

  async function copy(id: string, text: string) {
    setError("");
    try {
      await api.copy(text);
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
      {warning ? <button onClick={openSettings}>Check settings</button>
        : <small>Hold <kbd>{shortcut}</kbd> to dictate</small>}
    </header>
    {failed && <div role="alert" className="row error">Couldn’t load recent history. <button onClick={load}>Retry</button></div>}
    {offline && <div role="alert" className="row error">Couldn’t retrieve earlier selections. <button onClick={loadInputs}>Retry</button></div>}
    {error && <p className="error" role="alert">{error}</p>}
    {!failed && !items && <small>Loading history…</small>}
    {items?.length === 0 && <div className="empty">
      <Icon name="history" />
      <h2>Your dictations and spell checks will appear here</h2>
      <p>{warning ? "Open Settings to finish setup." : "Hold " + shortcut + " in a text field, speak, then release to paste."}</p>
    </div>}
    {items?.map((item, index) => {
      const date = new Date(item.started_at);
      const newDay = !index || new Date(items[index - 1].started_at).toDateString() !== date.toDateString();
      const active = playing === item.id;
      const spell = item.action === "spell_check";
      const original = item.original ?? earlier?.[item.id];
      const final = item.outcome === "unchanged" ? original ?? "" : item.text;
      return <div key={item.id}>
        {newDay && <h2>{dateLabel(date)}</h2>}
        <article>
          <div className="meta">
            <strong>{spell ? "Spell check" : "Dictation"}</strong>
            <time dateTime={item.started_at}>{time.format(date)}</time>
            <span>{item.app}</span>
            {item.has_audio && <button className="play" aria-label={active ? "Stop playback" : "Play recording"}
              aria-pressed={active} onClick={() => play(item.id)}>
              <Icon name={active ? "stop" : "play"} />{duration(item.duration_ms)}
            </button>}
            {final && <button className="copy" title="Copy final text" aria-label={copied === item.id ? "Copied" : "Copy final text"}
              onClick={() => copy(item.id, final)}>
              <Icon name={copied === item.id ? "check" : "copy"} />
            </button>}
          </div>
          <Comparison original={original} final={final} spell={spell} />
          {original == null && <small>{spell && !earlier && !offline ? "Loading selection…" : "Original unavailable"}</small>}
          {item.outcome === "unverified" && <small>Paste sent · unverified</small>}
        </article>
      </div>;
    })}
  </main>;
}
