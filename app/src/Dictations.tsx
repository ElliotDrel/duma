import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import logo from "../src-tauri/icons/128x128.png";
import { api, onUiEvent, type Recording } from "./api";

export type Page = "dictations" | "settings";

const paths = {
  dictations: "M3 10v4m4.5-8v12M12 3v18m4.5-15v12M21 10v4",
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
    {(["dictations", "settings"] as const).map(key => {
      const label = key === "settings" ? "Settings" : "Dictations";
      return <button key={key} aria-label={label} title={label} aria-current={page === key ? "page" : undefined}
        disabled={disabled || (!signedIn && key === "dictations")} onClick={() => change(key)}>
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

export function Dictations({ shortcut, warning, openSettings }: {
  shortcut: string; warning: boolean; openSettings: () => void;
}) {
  const [items, setItems] = useState<Recording[] | null>(null);
  const [failed, setFailed] = useState(false);
  const [copied, setCopied] = useState("");
  const [playing, setPlaying] = useState("");
  const [error, setError] = useState("");
  const copyTimer = useRef<number>(undefined);
  const player = useRef<HTMLAudioElement | null>(null);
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
      if (event.type === "done" && document.hasFocus()) void load();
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

  async function copy(item: Recording) {
    setError("");
    try {
      await api.copy(item.text);
      setCopied(item.id);
      clearTimeout(copyTimer.current);
      copyTimer.current = window.setTimeout(() => setCopied(""), 1600);
    } catch {
      setError("Couldn’t copy. Select the text and copy it manually.");
    }
  }

  return <main className="history">
    <header className="row">
      <h1>Dictations</h1>
      {warning ? <button onClick={openSettings}>Check settings</button>
        : <small>Hold <kbd>{shortcut}</kbd> to dictate</small>}
    </header>
    {failed && <div role="alert" className="row error">Couldn’t load recent dictations. <button onClick={load}>Retry</button></div>}
    {error && <p className="error" role="alert">{error}</p>}
    {!failed && !items && <small>Loading dictations…</small>}
    {items?.length === 0 && <div className="empty">
      <Icon name="dictations" />
      <h2>Your first dictation will appear here</h2>
      <p>{warning ? "Open Settings to finish setup." : "Hold " + shortcut + " in a text field, speak, then release to paste."}</p>
    </div>}
    {items?.map((item, index) => {
      const date = new Date(item.started_at);
      const newDay = !index || new Date(items[index - 1].started_at).toDateString() !== date.toDateString();
      const active = playing === item.id;
      return <div key={item.id}>
        {newDay && <h2>{dateLabel(date)}</h2>}
        <article>
          <div className="meta">
            <time dateTime={item.started_at}>{time.format(date)}</time>
            <span>{item.app}</span>
            {item.has_audio && <button className="play" aria-label={active ? "Stop playback" : "Play recording"}
              aria-pressed={active} onClick={() => play(item.id)}>
              <Icon name={active ? "stop" : "play"} />{duration(item.duration_ms)}
            </button>}
            <button className="copy" title="Copy dictation" aria-label={copied === item.id ? "Copied" : "Copy dictation"}
              onClick={() => copy(item)}>
              <Icon name={copied === item.id ? "check" : "copy"} />
            </button>
          </div>
          <p>{item.text}</p>
        </article>
      </div>;
    })}
  </main>;
}
