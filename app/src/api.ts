// Typed wrappers over the Tauri commands in src-tauri/src/lib.rs.
import { invoke as nativeInvoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type InputDevice = { id: string; name: string; is_default: boolean };

export type Attachment = { id: string; name: string };
export type Rating = { version?: number; helpful: boolean; note: string; attachments?: Attachment[] };

export type HistoryItem = {
  id: string;
  can_choose_retry: boolean;
  text_retry: "polish" | "spell_check" | null;
  source_run_id: string | null;
  root: string;
  stages: string[];
  variants: (string | null)[];
  selected: number | null;
  polish: "completed" | "timeout" | "failed" | "rejected" | null;
  feedback: Rating | null;
  draft?: Rating | null;
  action: "dictate" | "spell_check" | "solve_math";
  original: string | null;
  outcome: "confirmed" | "unverified" | "unchanged" | "not_pasted" | "failed" | "retried" | "cancelled" | "interrupted";
  failure: string | null;
  started_at: string;
  text: string;
  app: string | null;
  duration_ms: number;
  timings: [string, number][];
  has_audio: boolean;
  math_ranges?: [number, number][];
};

export type Settings = {
  show_menu_bar_icon?: boolean;
  math_dictation?: boolean;
  math_spell_check?: boolean;
  hotkeys: { dictate: string; spell_check: string; solve_math: string; paste_last: string; paste_raw: string; cancel: string };
  microphone: string | null;
  capture: { save_audio: boolean; excluded_apps: string[] };
};

export type Status = {
  epoch: string;
  signed_in: boolean;
  email: string | null;
  sync_pending?: boolean;
  settings_warning: string | null;
  accessibility_trusted: boolean;
  listener_running: boolean;
  shortcut_errors: [keyof Settings["hotkeys"], string][];
  missing_shortcuts: (keyof Settings["hotkeys"])[];
  default_hotkeys: Settings["hotkeys"];
  busy: boolean;
  data_dir: string;
  logs_dir: string;
  channel: string;
  version: string;
};

export type UiEvent =
  | { type: "formatting"; run_id: string; open: boolean }
  | { type: "listening" | "hands_free" }
  | { type: "working"; label: string }
  | { type: "secondary"; run_id: string | null; label: string; level: "info" | "warning" | "error"; working: boolean }
  | { type: "done"; action: string; run_id: string | null; paste_outcome: "Confirmed" | "Unverified" }
  | { type: "message"; level: "info" | "warning" | "error"; text: string }
  | { type: "idle" };

// A webview never adopts a new login. Tear down React (including playback),
// then discard its JS heap, queued callbacks and unsaved editor state.
let epoch = "";
export function currentEpoch() { return epoch; }

export async function startSession(mount: () => () => void) {
  let unmount: (() => void) | undefined;
  let closed = false;
  const reset = () => {
    if (closed) return;
    closed = true;
    epoch = "";
    unmount?.();
    window.location.reload();
  };
  await listen("duma://account-changed", reset);
  const initial = await nativeInvoke<Status>("status");
  if (closed) return;
  document.documentElement.dataset.channel = initial.channel;
  epoch = initial.epoch;
  unmount = mount();
}

export async function invoke<T>(command: string, args: Record<string, unknown> = {}): Promise<T> {
  const initial = epoch;
  if (!initial) throw new Error("Account changed");
  const result = await nativeInvoke<T>(command, { ...args, epoch: initial });
  if (epoch !== initial) throw new Error("Account changed");
  return result;
}

export const api = {
  releaseNotes: () => invoke<void>("release_notes"),
  revealFolder: (folder: "logs" | "data") => invoke<void>("reveal_folder", { folder }),
  recent: (limit: number) => invoke<HistoryItem[]>("recent_history", { limit }),
  setVersion: (id: string, version: { edits: number }) => invoke<void>("set_version", { id, version }),
  attach: async (id: string, file: File, version?: number): Promise<Attachment> => {
    const name = file.name || "Screenshot.png";
    const initial = epoch;
    const attachment = await nativeInvoke<string>("attach_feedback", await file.arrayBuffer(), {
      headers: {
        "x-epoch": initial, "x-run-id": id, "x-file-name": encodeURIComponent(name),
        "x-feedback-version": String(version ?? "final"),
      },
    });
    if (epoch !== initial) throw new Error("Account changed");
    return { id: attachment, name };
  },
  openAttachment: (id: string, attachmentId: string) => invoke<void>("open_attachment", { id, attachmentId }),
  feedbackPending: async (pending: boolean, orphaned: boolean) => {
    // The native side clears both close guards before notifying us of sign-out.
    const initial = epoch;
    if (!initial) return;
    try {
      await invoke("feedback_pending", { pending, orphaned });
    } catch (error) {
      if (epoch === initial) throw error;
    }
  },
  feedbackResult: (id: string) => invoke<HistoryItem>("feedback_result", { id }),
  feedback: (id: string, feedback: Rating, purpose: "draft" | "rating" | "submit", expected?: Rating | null) =>
    invoke<Rating | null>("save_feedback", { id, feedback, purpose, expected }),
  discardDraft: async (id: string, backup?: Rating | null) => {
    // Before the first successful backup this editor owns nothing on disk.
    if (backup) await invoke("save_feedback", { id, feedback: backup, purpose: "discard", expected: backup });
  },
  spellInputs: (ids: string[]) => invoke<Record<string, string>>("missing_spell_inputs", { ids }),
  retry: (id: string, mode: "full" | NonNullable<HistoryItem["text_retry"]>) => invoke<string>("retry_recording", { id, mode }),
  audio: (id: string) => invoke<ArrayBuffer>("recording_audio", { id }),
  copy: (id: string, side: "original" | "final" | "version", text: string) => invoke<void>("copy_result", { id, side, text }),
  inputDevices: () => invoke<[InputDevice[], "granted" | "denied" | "prompt" | "unknown"]>("input_devices"),
  testMicrophone: (device: string | null) => invoke<InputDevice>("test_microphone", { device }),
  status: async () => {
    const status = await invoke<Status>("status");
    if (status.epoch !== epoch) {
      window.location.reload();
      throw new Error("Account changed");
    }
    return status;
  },
  cancelActive: () => invoke<void>("cancel_active"),
  settings: () => invoke<Settings>("get_settings"),
  saveSettings: (settings: Settings, mathChanges: [boolean, boolean]) => invoke<void>("save_settings", { settings, mathChanges }),
  signIn: () => invoke<void>("sign_in"),
  signOut: () => invoke<void>("sign_out"),
  setShortcutMode: (mode: "record" | "global") => invoke<void>("set_shortcut_mode", { mode }),
  requestMicrophone: () => invoke<void>("request_microphone"),
  requestAccessibility: () => invoke<void>("request_accessibility"),
};

export function onUiEvent(handler: (event: UiEvent) => void): Promise<UnlistenFn> {
  return listen<UiEvent>("duma://ui", (e) => handler(e.payload));
}
