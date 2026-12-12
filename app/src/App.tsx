import { disable, enable, isEnabled } from "@tauri-apps/plugin-autostart";
import { openPath } from "@tauri-apps/plugin-opener";
import { useCallback, useEffect, useState } from "react";
import { api, type Settings, type Status } from "./api";

export function App() {
  const [status, setStatus] = useState<Status | null>(null);
  const [settings, setSettings] = useState<Settings | null>(null);
  const [keyMessage, setKeyMessage] = useState("");
  const [toast, setToast] = useState<string | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);

  const refresh = useCallback(async (scope: "all" | "status" = "all") => {
    setLoadError(null);
    try {
      if (scope === "status") {
        setStatus(await api.status());
        return;
      }
      const [status, settings] = await Promise.all([api.status(), api.settings()]);
      setStatus(status);
      setSettings(settings);
    } catch (error) {
      setLoadError(String(error));
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const loaded = status !== null && settings !== null;
  useEffect(() => {
    if (!loaded) return;
    const onFocus = () => void refresh("status");
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [loaded, refresh]);

  const save = async (next: Settings) => {
    try {
      await api.saveSettings(next);
      setSettings(next);
      void refresh("status");
      setToast("Saved");
    } catch (error) {
      setToast(String(error));
    }
    setTimeout(() => setToast(null), 2200);
  };

  const retry = loadError !== null && (
    <div className="setup" role="alert">
      <p>Couldn’t load {loaded ? "Duma’s status" : "Duma’s settings"}. {loadError}</p>
      <button onClick={() => void refresh(loaded ? "status" : "all")}>Retry</button>
    </div>
  );
  if (!loaded) return retry || <div className="loading">Loading…</div>;
  function keySaved(message: string) {
    setKeyMessage(message);
    void refresh("status");
  }
  const needsSetup = !status.api_key || !status.accessibility_trusted || !status.listener_running || status.shortcut_errors.length > 0;

  return (
    <div className="shell">
      <aside className="nav">
        <div className="brand">
          Duma{status.channel === "dev" && <span className="badge">dev</span>}
        </div>
        <div className="nav-foot">v{status.version}</div>
      </aside>
      <main>
        {retry}
        {needsSetup && <Setup status={status} onChange={keySaved} />}
        <SettingsPage settings={settings} status={status} onSave={save} onKeySaved={keySaved} />
        <p role="status">{keyMessage}</p>
      </main>
      {toast && <div className="toast">{toast}</div>}
    </div>
  );
}

function Setup({ status, onChange }: { status: Status; onChange: (message: string) => void }) {
  return (
    <section className="setup">
      <h2>Finish setting up</h2>
      {!status.listener_running && <button onClick={() => void api.restart()}>Restart Duma</button>}
      {status.shortcut_errors.map(([name, reason]) => <p key={name}>{name} · {reason}</p>)}
      {!status.api_key && (
        <div className="step">
          <p>Add your OpenAI API key. It is stored in your system keychain, never in files or logs.</p>
          <ApiKeyField onSaved={onChange} />
        </div>
      )}
      {!status.accessibility_trusted && (
        <div className="step">
          <p>
            Grant Accessibility access so Duma can read the field you're typing in and paste into it. After enabling
            Duma in System Settings, return here.
          </p>
          <button onClick={() => void api.requestAccessibility()}>Open Accessibility settings</button>
        </div>
      )}
    </section>
  );
}

function ApiKeyField({ onSaved }: { onSaved: (message: string) => void }) {
  const [checking, setChecking] = useState(false);
  const [key, setKey] = useState("");
  const [error, setError] = useState<string | null>(null);
  return (
    <div className="row">
      <input
        type="password"
        aria-label="OpenAI API key"
        disabled={checking}
        placeholder="sk-…"
        value={key}
        onChange={(e) => setKey(e.target.value)}
        autoComplete="off"
        spellCheck={false}
      />
      <button
        disabled={!key.trim() || checking}
        onClick={async () => {
          try {
            setChecking(true);
            const message = await api.setApiKey(key);
            setKey("");
            setError(null);
            onSaved(message);
          } catch (e) {
            setError(String(e));
          } finally {
            setChecking(false);
          }
        }}
      >
        {checking ? "Checking…" : "Save key"}
      </button>
      {error && <span className="error">{error}</span>}
    </div>
  );
}

// ---------------------------------------------------------------------------------------------

// ---------------------------------------------------------------------------------------------

function LoginToggle() {
  const [enabled, setEnabled] = useState<boolean>();
  const [error, setError] = useState(false);
  useEffect(() => {
    void isEnabled().then(setEnabled).catch(() => setError(true));
  }, []);
  return (
    <label className="check">
      <input type="checkbox" checked={enabled ?? false} disabled={enabled === undefined}
        onChange={async (event) => {
          const next = event.target.checked;
          try {
            await (next ? enable() : disable());
            setEnabled(next);
            setError(false);
          } catch {
            setError(true);
          }
        }} />
      Start Duma when I log in
      {error && <span role="alert">Check your system login settings.</span>}
    </label>
  );
}

function lines(list: string[]) {
  return list.join("\n");
}
function parseLines(text: string) {
  return text
    .split(/[\n,]/)
    .map((s) => s.trim())
    .filter(Boolean);
}

function SettingsPage({
  settings,
  status,
  onSave,
  onKeySaved,
}: {
  settings: Settings;
  status: Status;
  onSave: (s: Settings) => Promise<void>;
  onKeySaved: (message: string) => void;
}) {
  const [changing, setChanging] = useState(false);
  const [draft, setDraft] = useState<Settings>(settings);
  const [excluded, setExcluded] = useState(lines(settings.capture.excluded_apps));
  useEffect(() => {
    setDraft(settings);
    setExcluded(lines(settings.capture.excluded_apps));
  }, [settings]);

  const set = <K extends keyof Settings>(key: K, value: Settings[K]) => setDraft({ ...draft, [key]: value });
  const merged: Settings = {
    ...draft,
    capture: { ...draft.capture, excluded_apps: parseLines(excluded) },
  };
  const dirty = JSON.stringify(merged) !== JSON.stringify(settings);

  return (
    <section className="page">
      <h1>Settings</h1>
      {status.settings_warning && <p role="alert" className="error">{status.settings_warning}</p>}

      {status.api_key && <div className="card">
        <div className="row">
          OpenAI key · {status.api_key}
          <button onClick={() => setChanging(!changing)}>{changing ? "Cancel" : "Change"}</button>
        </div>
        {changing && <ApiKeyField onSaved={(message) => { setChanging(false); onKeySaved(message); }} />}
      </div>}

      <h2>Shortcuts</h2>
      <div className="card grid2">
        {(["dictate", "spell_check", "paste_last", "cancel"] as const).map((k) => (
          <label key={k}>
            {{ dictate: "Dictate (hold to talk)", spell_check: "Spell check the selection", paste_last: "Paste last result", cancel: "Cancel (while active)" }[k]}
            <input value={draft.hotkeys[k]} onChange={(e) => set("hotkeys", { ...draft.hotkeys, [k]: e.target.value })} />
            <span className="error">{status.shortcut_errors.find(([name]) => name === k)?.[1]}</span>
          </label>
        ))}
      </div>

      {status.channel === "prod" && <LoginToggle />}
      <h2>Data capture</h2>
      <div className="card">
        <label className="check">
          <input
            type="checkbox"
            checked={draft.capture.save_audio}
            onChange={(e) => set("capture", { ...draft.capture, save_audio: e.target.checked })}
          />
          Keep the audio of every dictation
        </label>
        <label>
          Never read text in these apps (one per line)
          <textarea rows={3} value={excluded} onChange={(e) => setExcluded(e.target.value)} />
        </label>
        <div className="row">
          <button onClick={() => void openPath(status.logs_dir)}>Open logs</button>
          <button onClick={() => void openPath(status.data_dir)}>Open data folder</button>
        </div>
      </div>

      <div className="savebar">
        <button className="primary" disabled={!dirty} onClick={() => void onSave(merged)}>
          Save settings
        </button>
      </div>
    </section>
  );
}
