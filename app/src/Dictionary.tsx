import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "./api";

type Entry = { paused_alias?: string; id: string; term: string; alias: string | null; learned_from: string | null };
type Book = { revision: number; entries: Entry[] };
type Change =
  | { kind: "save"; id?: string; term: string; alias: string | null }
  | { kind: "remove"; id: string }
  | { kind: "import"; text: string }
  | { kind: "correction"; from: string; term: string };

export function Dictionary() {
  const [book, setBook] = useState<Book>();
  const [refresh, setRefresh] = useState(0);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [query, setQuery] = useState("");
  const [mode, setMode] = useState<"save" | "import" | "correction">("save");
  const [edit, setEdit] = useState<string>();
  const [term, setTerm] = useState("");
  const [alias, setAlias] = useState("");

  function reset(entry?: Entry) {
    setEdit(entry?.id);
    setTerm(entry?.term ?? "");
    setAlias(entry?.alias ?? entry?.paused_alias ?? "");
    setMode("save");
    setNotice("");
  }
  async function update(change?: Change) {
    setPending(true);
    setError("");
    try {
      const next = await invoke<Book>("dictionary", change ? { change, revision: book?.revision } : {});
      setBook(next);
      if (change || !book) reset();
      if (change) {
        setQuery("");
        setNotice(change.kind === "correction" && !next.entries.some(e => e.learned_from === change.from.trim().replace(/\s+/gu, " ").toLowerCase())
          ? "Correction noted. Repeat it to teach Duma the spelling."
          : change.kind === "remove" ? "Removed" : "Saved");
      }
    } catch (reason) {
      setError(String(reason));
    } finally {
      setPending(false);
    }
  }
  useEffect(() => { void update(); }, []);
  useEffect(() => {
    let active = true;
    const sync = () => {
      if (active) void invoke("request_sync").catch(reason => { if (active) setError(String(reason)); });
    };
    // Only the user opening or refocusing the page requests remote changes.
    // The sync event below schedules a local reload after any edit finishes.
    const off = listen("duma://synced", () => setRefresh(n => n + 1));
    void off.then(sync);
    window.addEventListener("focus", sync);
    return () => {
      active = false;
      window.removeEventListener("focus", sync);
      void off.then(stop => stop());
    };
  }, []);
  useEffect(() => {
    if (!refresh || pending || edit || term || alias) return;
    let active = true;
    void invoke<Book>("dictionary", {}).then(next => {
      if (!active) return;
      setBook(old => old && old.revision >= next.revision ? old : next);
      setRefresh(0);
    }).catch(reason => { if (active) setError(String(reason)); });
    return () => { active = false; };
  }, [refresh, pending, edit, term, alias]);
  const search = query.trim().toLowerCase();
  const entries = book?.entries.filter(e => [e.term, e.alias, e.paused_alias, e.learned_from].some(s => s?.toLowerCase().includes(search)))
    .sort((a, b) => a.term.localeCompare(b.term)) ?? [];
  const correction = mode === "correction";
  const learned = edit && book?.entries.find(e => e.id === edit)?.learned_from;
  return <main className="dictionary">
    <header className="row"><h1>Dictionary</h1><small role="status">{notice}</small></header>
    <p>Teach Duma how to spell names and terms in dictation and spell check.</p>
    {error && <div className="row error" role="alert">{error}<button onClick={() => void update()}>Reload</button></div>}
    <fieldset disabled={pending || !book}>
      <form className="card" onSubmit={event => {
        event.preventDefault();
        void update(mode === "import" ? { kind: mode, text: term }
          : correction ? { kind: "correction", from: alias, term }
          : { kind: "save", id: edit, term, alias: alias.trim() || null });
      }}>
        {edit ? <strong>Edit entry</strong> : <div className="modes">
          {(["save", "import", "correction"] as const).map(key =>
            <button key={key} type="button" aria-pressed={mode === key}
              onClick={() => { reset(); setMode(key); }}>
              {key === "save" ? "Add entry" : key === "import" ? "Import" : "Record correction"}
            </button>)}
        </div>}
        {mode === "import" ? <label>Preferred spellings, one per line
          <textarea rows={4} value={term} required onChange={e => setTerm(e.target.value)} />
        </label> : <div className="fields">
          {learned ? <div>Learned from “{learned}”</div> : <label>{correction ? "Incorrect spelling" : "Shortcut (optional)"}
            <input maxLength={128} value={alias} required={correction} placeholder={correction ? "Superbase" : "aky flow"} onChange={e => setAlias(e.target.value)} />
          </label>}
          <label>{correction || learned ? "Correct spelling" : "Preferred spelling or expansion"}
            <input maxLength={128} value={term} required placeholder={correction ? "Supabase" : "Akiflow"} onChange={e => setTerm(e.target.value)} />
          </label>
        </div>}
        <div className="row">
          <small>{correction ? "Two matching corrections create a spelling hint. Dismiss it anytime."
            : mode === "save" && alias.trim() ? "Duma always replaces this shortcut locally. It matches whole words, ignoring case."
            : "Duma shares relevant spelling hints with the speech and writing models."}</small>
          {edit && <button type="button" onClick={() => reset()}>Cancel</button>}
          <button className="primary" disabled={!term.trim() || (correction && !alias.trim())}>
            {correction ? "Record" : mode === "import" ? "Import terms" : "Save"}
          </button>
        </div>
      </form>
      <div className="row">
        <h2>Saved entries ({book?.entries.length ?? 0})</h2>
        <input type="search" placeholder="Search entries" aria-label="Search entries" value={query} onChange={e => setQuery(e.target.value)} />
      </div>
      {entries.map(e => <div className="row entry" key={e.id}>
        <div><strong>{e.term}</strong>
          <small>{e.paused_alias ? "Conflict. Paused shortcut " + e.paused_alias : e.alias ? "Replaces “"+e.alias+"”" : e.learned_from ? "Learned from “"+e.learned_from+"”" : "Spelling hint"}</small>
        </div>
        <button onClick={() => { reset(e); document.querySelector(".dictionary form")?.scrollIntoView({block:"center"}); }}>Edit</button>
        <button onClick={() => void update({kind:"remove", id:e.id})}>{e.learned_from ? "Dismiss" : "Remove"}</button>
      </div>)}
      {!entries.length && book && <small>{search ? "No matching entries" : "Add a spelling or shortcut to get started."}</small>}
    </fieldset>
  </main>;
}
