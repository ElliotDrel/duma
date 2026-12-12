import { disable, enable, isEnabled } from "@tauri-apps/plugin-autostart";
import { openPath } from "@tauri-apps/plugin-opener";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { api, type Settings } from "./api";
import { labels, Shortcut } from "./Shortcut";

function useLoad<T>(name: string, request: () => Promise<T>) {
  const [value, setValue] = useState<T | null>(null);
  const [error, setError] = useState("");
  const load = useCallback(async () => {
    try {
      setValue(await request());
      setError("");
    } catch (reason) {
      setError(String(reason));
    }
  }, [request]);
  useEffect(() => { void load(); }, [load]);
  const retry = error && (
    <div className="row error" role="alert">
      Couldn’t load {name}. {error}
      <button onClick={load}>Retry</button>
    </div>
  );
  return { value, setValue, load, retry, failed: !!error };
}

export function App() {
  const { value: status, load: refresh, retry: statusRetry, failed: statusFailed } = useLoad("status", api.status);
  const { value: settings, setValue, load: reload, retry: settingsRetry } = useLoad("settings", api.settings);
  const { value: inputs, load: list, retry: inputRetry, failed: inputFailed } = useLoad("microphones", api.inputDevices);
  const [changing, setChanging] = useState(false);
  const [keyMessage, setKeyMessage] = useState("");
  const [testing, setTesting] = useState(false);
  const [micError, setMicError] = useState("");
  const [notice, setNotice] = useState("");
  const timeout = useRef<number>(undefined);
  const writes = useRef(Promise.resolve());

  useEffect(() => {
    const onFocus = () => { void refresh(); void list(); };
    const timer = window.setInterval(() => {
      if (!document.hasFocus()) return;
      if (!statusFailed) void refresh();
      if (!inputFailed && !testing) void list();
    }, 2000);
    window.addEventListener("focus", onFocus);
    return () => {
      window.clearInterval(timer);
      window.removeEventListener("focus", onFocus);
    };
  }, [refresh, list, statusFailed, inputFailed, testing]);

  function saved() {
    clearTimeout(timeout.current);
    setNotice("Saved");
    timeout.current = window.setTimeout(() => setNotice(""), 1800);
  }

  // Keep blur and click saves in order even when the first write is still pending.
  function save(next: Settings) {
    setValue(next);
    const pending = writes.current.then(async () => {
      try {
        await api.saveSettings(next);
        if (writes.current === pending) saved();
        void refresh();
      } catch (error) {
        clearTimeout(timeout.current);
        setNotice(`Couldn’t save settings. ${error}`);
        if (writes.current === pending) await reload();
      }
    });
    writes.current = pending;
  }

  const retry = (statusRetry || settingsRetry) && <>{statusRetry}{settingsRetry}</>;
  if (!status || !settings) return <main>{retry || "Loading…"}</main>;

  const { microphone, tested_microphone, capture, hotkeys } = settings;
  const [devices, denied] = inputs ?? [[], false];
  const selected = devices.find((d) => microphone ? d.id === microphone : d.is_default);
  const micReady = !testing && !inputRetry && !denied && !!selected && selected.id === tested_microphone && !micError;
  const shortcutsReady = status.listener_running && !status.shortcut_errors.length;
  const setup = !status.api_key || !micReady || !status.accessibility_trusted || !shortcutsReady;

  const key = (
    <div>
      {status.api_key && (
        <div className="row">
          <span>{status.api_key}</span>
          <button onClick={() => { setChanging(!changing); setKeyMessage(""); }}>{changing ? "Cancel" : "Change"}</button>
        </div>
      )}
      {(!status.api_key || changing) && (
        <ApiKeyField onSaved={(message) => {
          setKeyMessage(message);
          setChanging(false);
          void refresh();
        }} />
      )}
      {keyMessage && <small role="status">{keyMessage}</small>}
    </div>
  );

  const mic = (
    <div>
      <div className="row">
        <select aria-label="Microphone" value={microphone ?? ""} onFocus={list}
          onChange={(event) => {
            setMicError("");
            save({ ...settings, microphone: event.target.value || null, tested_microphone: null });
          }}>
          <option value="">System default</option>
          {microphone && !selected && <option value={microphone}>Unavailable</option>}
          {devices.map(({ id, name }) => <option key={id} value={id}>{name}</option>)}
        </select>
        <button disabled={testing || status.busy} onClick={async () => {
          setTesting(true);
          setMicError("");
          try {
            const device = await api.testMicrophone(microphone);
            save({ ...settings, tested_microphone: device.id });
            void list();
          } catch (error) {
            setMicError(String(error));
          } finally {
            setTesting(false);
          }
        }}>{testing ? "Testing…" : "Test microphone"}</button>
      </div>
      {inputRetry}
      {micReady && <small role="status">Microphone works · {selected.name}</small>}
      {(micError || denied) && <small className="error" role="alert">{micError || "Allow microphone access in system privacy settings."}</small>}
    </div>
  );

  return (
    <main>
      <header className="row">
        <h1>Settings{status.channel === "dev" && <span className="badge">dev</span>}</h1>
        <small className={notice && notice !== "Saved" ? "error" : ""} role="status">{notice}</small>
      </header>
      {retry}
      {status.settings_warning && <p role="alert" className="error">{status.settings_warning}</p>}
      <fieldset disabled={testing}>
        {setup && <h2>Finish setting up</h2>}
        <section className={setup ? "card setup" : "card"}>
          <Step title="OpenAI key" done={setup ? !!status.api_key : undefined}>{key}</Step>
          <Step title="Microphone" done={setup ? micReady : undefined}>{mic}</Step>
          {setup && <>
            <Step title="Accessibility" done={status.accessibility_trusted}>
              {!status.accessibility_trusted && <>
                <small>Allow Duma to read the selected text and paste at your cursor.</small>
                <button onClick={api.requestAccessibility}>Open Accessibility settings</button>
              </>}
            </Step>
            <Step title="Shortcuts" done={shortcutsReady}>
              {!status.listener_running && <>
                <small>Shortcuts are off. Restart after granting Accessibility access.</small>
                <button disabled={status.busy} onClick={api.restart}>Restart Duma</button>
              </>}
              {status.shortcut_errors.map(([name, reason]) =>
                <small className="error" key={name}>{labels[name]} · {reason}</small>)}
            </Step>
          </>}
        </section>

        <h2>Shortcuts</h2>
        <section className="card">
          {(["dictate", "spell_check", "paste_last", "cancel"] as const).map((action) => (
            <Shortcut key={action} action={action} value={hotkeys[action]}
              error={status.shortcut_errors.find(([name]) => name === action)?.[1]}
              save={(value) => save({ ...settings, hotkeys: { ...hotkeys, [action]: value } })} />
          ))}
        </section>

        <h2>Preferences</h2>
        <section className="card">
          {status.channel === "prod" && <LoginToggle onSaved={saved} />}
          <label className="check">
            <input type="checkbox" checked={capture.save_audio}
              onChange={(event) => save({ ...settings, capture: { ...capture, save_audio: event.target.checked } })} />
            Keep the audio of every dictation
          </label>
          <label>
            Never read text in these apps (one per line)
            <textarea rows={2} key={capture.excluded_apps.join("\n")} defaultValue={capture.excluded_apps.join("\n")}
              onBlur={(event) => {
                const apps = event.target.value.split(/[\n,]/).map((s) => s.trim()).filter(Boolean);
                if (apps.join("\n") !== capture.excluded_apps.join("\n")) {
                  save({ ...settings, capture: { ...capture, excluded_apps: apps } });
                }
              }} />
          </label>
        </section>
      </fieldset>
      <footer className="row">
        <button onClick={() => void openPath(status.logs_dir)}>Open logs</button>
        <button onClick={() => void openPath(status.data_dir)}>Open data folder</button>
        <small>Duma v{status.version}</small>
      </footer>
    </main>
  );
}

function Step({ title, done, children }: { title: string; done?: boolean; children: ReactNode }) {
  return (
    <div className="step">
      <strong>{done !== undefined && <span aria-label={done ? "Done" : "Required"}>{done ? "✓" : "○"} </span>}{title}</strong>
      <div>{children}</div>
    </div>
  );
}

function LoginToggle({ onSaved }: { onSaved: () => void }) {
  const { value, setValue, retry } = useLoad("login setting", isEnabled);
  const [error, setError] = useState(false);
  return retry || (
    <label className="check">
      <input type="checkbox" checked={value ?? false} disabled={value === null}
        onChange={async (event) => {
          const next = event.target.checked;
          try {
            await (next ? enable() : disable());
            setValue(next);
            setError(false);
            onSaved();
          } catch {
            setError(true);
          }
        }} />
      Start Duma when I log in
      {error && <span role="alert">Check your system login settings.</span>}
    </label>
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
      {error && <span className="error" role="alert">{error}</span>}
    </div>
  );
}
