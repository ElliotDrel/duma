import { disable, enable, isEnabled } from "@tauri-apps/plugin-autostart";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, onUiEvent, type Settings, type Status } from "./api";
import { core, labels, Shortcut, type CoreAction } from "./Shortcut";
import { keyboard } from "./keyboard";
import { Dictionary } from "./Dictionary";
import { History, Sidebar, type Page } from "./History";

const { mac, display } = keyboard;

function useLoad<T>(name: string, request: () => Promise<T>) {
  const [value, assign] = useState<T | null>(null);
  const generation = useRef(0);
  function setValue(next: T) {
    generation.current++;
    assign(next);
  }
  const [error, setError] = useState("");
  const load = useCallback(async () => {
    const token = ++generation.current;
    try {
      const data = await request();
      if (token !== generation.current) return;
      assign(data);
      setError("");
    } catch (reason) {
      if (token === generation.current) setError(String(reason));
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
  const [page, setPage] = useState<Page | null>(null);
  const [target, setTarget] = useState<CoreAction | null>(null);
  const [cancelError, setCancelError] = useState("");
  useEffect(() => {
    if (!target) return;
    const button = document.getElementById(`shortcut-${target}`);
    button?.scrollIntoView({ block: "center" });
    button?.focus({ preventScroll: true });
    setTarget(null);
  }, [target]);
  const { value: status, load: refresh, retry: statusRetry, failed: statusFailed } = useLoad("status", api.status);
  const { value: settings, setValue, load: reload, retry: settingsRetry } = useLoad("settings", api.settings);
  const { value: inputs, load: list, retry: inputRetry, failed: inputFailed } = useLoad("microphones", api.inputDevices);
  const [heard, setHeard] = useState("");
  const [level, setLevel] = useState(0);
  const [activity, setActivity] = useState("");
  const [testing, setTesting] = useState(false);
  const [micError, setMicError] = useState("");
  const [openError, setOpenError] = useState("");
  const [notice, setNotice] = useState("");
  const timeout = useRef<number>(undefined);
  const writes = useRef(Promise.resolve());

  useEffect(() => {
    const synced = listen("duma://synced", () => { const tail = writes.current; void tail.then(() => { if (tail === writes.current) return reload(); }); });
    const pages = listen<Page>("duma://page", e => setPage(e.payload));
    const preferences = (e: KeyboardEvent) => {
      if (mac && e.metaKey && e.key === ",") {
        e.preventDefault();
        setPage("settings");
      }
    };
    window.addEventListener("keydown", preferences);
    return () => {
      void synced.then(stop => stop());
      void pages.then(stop => stop());
      window.removeEventListener("keydown", preferences);
    };
  }, []);

  useEffect(() => {
    const events = onUiEvent(event => {
      if (event.type === "listening") setActivity("Listening");
      setCancelError("");
      if (event.type === "hands_free") setActivity("Hands-free");
      if (event.type === "working") setActivity(event.label);
      if (event.type === "message" || event.type === "idle" || event.type === "done") setActivity("");
    });
    return () => { void events.then(stop => stop()); };
  }, []);

  useEffect(() => {
    const onFocus = () => { void refresh(); void list(); setMicError(""); };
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
    const mathChanges: [boolean, boolean] = [
      !!settings?.math_dictation !== !!next.math_dictation,
      !!settings?.math_spell_check !== !!next.math_spell_check,
    ];
    setValue(next);
    const pending = writes.current.then(async () => {
      try {
        await api.saveSettings(next, mathChanges);
        if (writes.current === pending) { saved(); await reload(); }
        void refresh();
      } catch (error) {
        clearTimeout(timeout.current);
        setNotice(`Couldn’t save settings. ${error}`);
        if (writes.current === pending) await reload();
      }
    });
    writes.current = pending;
  }

  async function openResource(resource: "logs" | "data" | "notes") {
    try {
      await (resource === "notes" ? api.releaseNotes() : api.revealFolder(resource));
      setOpenError("");
    } catch (error) {
      setOpenError(`Couldn’t open ${resource === "notes" ? "release notes" : "folder"}. ${error}`);
    }
  }

  const retry = (statusRetry || settingsRetry) && <>{statusRetry}{settingsRetry}</>;
  if (!status || !settings) return <main>{retry || "Loading…"}</main>;

  const { microphone, capture, hotkeys } = settings;
  const [devices, permission] = inputs ?? [[], "unknown"];
  const preferred = devices.find(d => d.id === microphone);
  const selected = preferred ?? (mac || !microphone ? devices.find(d => d.is_default) : undefined);
  const denied = permission === "denied";
  const prompt = permission === "prompt";
  const micReady = !inputRetry && !denied && !prompt && !!selected && !micError;
  const shortcutsReady = status.accessibility_trusted && status.listener_running && !status.shortcut_errors.some(([name]) => name in core);
  const problems = (Object.keys(core) as CoreAction[]).filter(action =>
    status.missing_shortcuts.includes(action) || status.shortcut_errors.some(([name]) => name === action));
  const missing = problems.every(action => status.missing_shortcuts.includes(action));
  const setup = !status.signed_in || !micReady || !shortcutsReady;

  const current = !status.signed_in ? "settings" : page ?? (setup ? "settings" : "history");
  const mic = (
    <div>
      <div className="row">
        <select aria-label="Microphone" disabled={testing} value={microphone ?? ""} onFocus={list}
          onChange={(event) => {
            setMicError("");
            setHeard("");
            save({ ...settings, microphone: event.target.value || null });
          }}>
          <option value="">{mac ? "Automatic (built-in first)" : "System default"}</option>
          {microphone && !preferred && <option value={microphone}>Preferred microphone disconnected</option>}
          {devices.map(({ id, name }) => <option key={id} value={id}>{name}</option>)}
        </select>
        {denied || prompt ? <button onClick={() => void api.requestMicrophone().then(list).catch(e => setMicError(String(e)))}>
          {prompt ? "Allow microphone" : "Open privacy settings"}
        </button> : <button disabled={testing || status.busy || !selected} onClick={async () => {
          setTesting(true);
          setLevel(0);
          setHeard("");
          setMicError("");
          let stopMeter: (() => void) | undefined;
          try {
            stopMeter = await listen<number>("duma-level", e => setLevel(e.payload));
            const device = await api.testMicrophone(microphone);
            setHeard(device.id);
          } catch (error) {
            setMicError(String(error));
          } finally {
            stopMeter?.();
            setTesting(false);
            void list();
          }
        }}>{testing ? "Speak now…" : "Check sound"}</button>}
      </div>
      {inputRetry}
      {testing && <meter aria-label="Sound level" value={level} max="100" />}
      {!testing && micReady && <small role="status">{heard === selected.id ? "Sound detected" : microphone && !preferred ? "Using fallback" : permission === "granted" ? "Access granted" : "Selected"} · {selected.name}</small>}
      {prompt && <small>Duma needs your microphone to hear dictation. The optional sound check stays on this device.</small>}
      {(micError || denied || (inputs && !prompt && !selected)) && <small className="error" role="alert">{micError || (denied ? "Turn on Duma in Microphone settings." : "Connect a microphone or choose another input.")}</small>}
    </div>
  );

  return (
    <div className="shell">
      <Sidebar page={current} change={setPage} disabled={testing} signedIn={status.signed_in} />
      <div className="workspace">
      {problems.length > 0 && <div className="shortcut-warning" role="status">
        <strong>{missing ? (problems.length === 1 ? "Missing shortcut" : "Missing shortcuts") : "Shortcut unavailable"}</strong>
        {problems.map(action => <button key={action} disabled={testing} onClick={() => {
          setPage("settings");
          setTarget(action);
        }}>{status.missing_shortcuts.includes(action) ? "Set" : "Fix"} {core[action]} shortcut</button>)}
      </div>}
      {(status.busy || !!activity) && <div className="run-controls">
        <button onClick={() => void api.cancelActive().catch(reason => setCancelError(String(reason)))}>Cancel current action</button>
        {cancelError && <span role="alert" className="error">{cancelError}</span>}
      </div>}
      {status.sync_pending && <p role="status">Sync delayed. Duma will retry automatically.</p>}
      {current === "dictionary" ? <Dictionary /> : current === "history" ? (
        <History shortcut={display(hotkeys.dictate)} warning={setup || !!status.settings_warning}
          openSettings={() => setPage("settings")} />
      ) : <main className="settings">
      <header className="row">
        <h1>{setup ? "Set up Duma" : "Settings"}{status.channel === "dev" && <span className="badge">dev</span>}</h1>
        <small className={notice && notice !== "Saved" ? "error" : ""} role="status">{notice}</small>
      </header>
      {retry}
      {status.settings_warning && <p role="alert" className="error">{status.settings_warning}</p>}
      <section className="guide" role="status">
        <strong>{activity || (setup ? "Get ready to dictate" : hotkeys.dictate ? "Ready to dictate" : "Dictate shortcut off")}</strong>
        <p>{!status.signed_in ? "Sign in with Google. Duma will bring you back here." :
          !micReady ? "Choose a microphone and allow access." :
          !status.accessibility_trusted ? "Enable Duma in System Settings → Privacy & Security → Accessibility. Shortcuts connect automatically." :
          !shortcutsReady ? "Check the shortcut settings below." :
          !hotkeys.dictate ? "You can still use your other shortcuts." :
          <>Hold <kbd>{display(hotkeys.dictate)}</kbd> while you speak, then release to paste.
            {hotkeys.dictate === "Fn" && <> For hands-free, double-tap <kbd>Fn</kbd> or press <kbd>Fn Space</kbd>. Tap <kbd>Fn</kbd> to finish.</>}</>}</p>
      </section>
      <fieldset disabled={testing}>
        <section className={setup ? "card setup" : "card"}>
          <Step title="Sign in" done={setup ? status.signed_in : undefined}>
            <Account status={status} refresh={refresh} />
          </Step>
          <Step title="Microphone" done={setup ? micReady : undefined}>{mic}</Step>
          {setup && <>
            <Step title="Accessibility" done={status.accessibility_trusted}>
              {!status.accessibility_trusted && <>
                <small>Allow Duma to read the selected text and paste at your cursor.</small>
                <button onClick={() => void api.requestAccessibility().catch(e => setNotice(String(e)))}>Open Accessibility settings</button>
              </>}
            </Step>
            <Step title="Shortcuts" done={shortcutsReady}>
              {!status.accessibility_trusted ? <small>Waiting for Accessibility access</small> :
                !status.listener_running ? <small role="alert" className="error">Shortcuts are offline. Retrying automatically…</small> :
                !hotkeys.dictate || problems.includes("dictate") ? <small>Listener connected</small> :
                <small>Connected · Hold {display(hotkeys.dictate)} to dictate</small>}
              {status.shortcut_errors.map(([name, reason]) =>
                <small className="error" key={name}>{labels[name]} · {reason}</small>)}
            </Step>
          </>}
        </section>

        <div className="row shortcut-heading">
          <h2>Shortcuts</h2>
          <button onClick={() => save({ ...settings, hotkeys: status.default_hotkeys })}>Reset shortcuts to defaults</button>
        </div>
        <section className="card">
          {(["dictate", "spell_check", "solve_math", "paste_last", "paste_raw", "cancel"] as const).map((action) => (
            <Shortcut key={action} action={action} value={hotkeys[action]}
              error={status.shortcut_errors.find(([name]) => name === action)?.[1]}
              save={(value) => save({ ...settings, hotkeys: { ...hotkeys, [action]: value } })} />
          ))}
        </section>

        <h2>Preferences</h2>
        <section className="card">
          {status.channel === "prod" && <LoginToggle onSaved={saved} />}
          {mac && <label className="check">
            <input type="checkbox" checked={settings.show_menu_bar_icon ?? false}
              onChange={(event) => save({ ...settings, show_menu_bar_icon: event.target.checked })} />
            Show Duma in the menu bar
          </label>}
          <label className="check">
            <input type="checkbox" checked={settings.math_dictation ?? false}
              onChange={(event) => save({ ...settings, math_dictation: event.target.checked })} />
            Math mode for voice typing
          </label>
          <label className="check">
            <input type="checkbox" checked={settings.math_spell_check ?? false}
              onChange={(event) => save({ ...settings, math_spell_check: event.target.checked })} />
            Math mode for spell check
          </label>
          <label className="check">
            <input type="checkbox" checked={capture.save_audio}
              onChange={(event) => save({ ...settings, capture: { ...capture, save_audio: event.target.checked } })} />
            Keep the audio of every dictation
          </label>
          <label>
            Never read text or save audio in these apps (one per line)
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
        <button onClick={() => void openResource("logs")}>Show logs folder</button>
        <button onClick={() => void openResource("data")}>Show data folder</button>
        <small>{status.channel === "prod"
          ? <button onClick={() => void openResource("notes")}>Duma v{status.version} · Release notes</button>
          : <>Duma v{status.version}</>}</small>
      </footer>
      {openError && <small className="error" role="alert">{openError}</small>}
      </main>}
      </div>
    </div>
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

function Account({ status, refresh }: { status: Status; refresh: () => Promise<void> }) {
  const { signed_in, email, busy } = status;
  const attempt = useRef(0);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState("");

  async function changeAccount() {
    const current = ++attempt.current;
    setPending(true);
    setError("");
    try {
      await (signed_in ? api.signOut() : api.signIn());
    } catch (reason) {
      if (current === attempt.current) setError(String(reason));
    } finally {
      if (current === attempt.current) {
        await refresh();
        if (current === attempt.current) setPending(false);
      }
    }
  }

  return (
    <div className="row">
      {email && <span>{email}</span>}
      <button disabled={signed_in ? pending : busy} onClick={changeAccount}>
        {signed_in ? "Sign out" : pending ? "Try again" : "Sign in with Google"}
      </button>
      {pending && <small role="status">{signed_in ? "Signing out…" : "Finish signing in in your browser."}</small>}
      {error && <small className="error" role="alert">{error}</small>}
    </div>
  );
}
