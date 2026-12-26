// Typed wrappers over the Tauri commands in src-tauri/src/lib.rs.
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type InputDevice = { id: string; name: string; is_default: boolean };

export type Attachment = { id: string; name: string };
export type Rating = { helpful: boolean; note: string; attachments?: Attachment[] };

export type HistoryItem = {
  id: string;
  raw: boolean;
  feedback: Rating | null;
  action: "dictate" | "spell_check" | "solve_math";
  original: string | null;
  outcome: "confirmed" | "unverified" | "unchanged" | "not_pasted" | "failed" | "retried";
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
  signed_in: boolean;
  email: string | null;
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
  | { type: "secondary"; label: string; level: "info" | "warning" | "error"; working: boolean }
  | { type: "done"; run_id: string | null; paste_outcome: "Confirmed" | "Unverified" }
  | { type: "message"; level: "info" | "warning" | "error"; text: string }
  | { type: "idle" };

export const api = {
  recent: (limit: number) => invoke<HistoryItem[]>("recent_history", { limit }),
  setVersion: (id: string, version: "raw" | "polished") => invoke<void>("set_version", { id, version }),
  attach: async (id: string, file: File): Promise<Attachment> => {
    const name = file.name || "Screenshot.png";
    const attachment = await invoke<string>("attach_feedback", await file.arrayBuffer(), {
      headers: { "x-run-id": id, "x-file-name": encodeURIComponent(name) },
    });
    return { id: attachment, name };
  },
  openAttachment: (id: string, attachmentId: string) => invoke<void>("open_attachment", { id, attachmentId }),
  feedback: (id: string, feedback: Rating) => invoke<void>("save_feedback", { id, feedback }),
  spellInputs: () => invoke<Record<string, string>>("missing_spell_inputs"),
  retry: (id: string, mode: "full" | "polish") => invoke<string>("retry_recording", { id, mode }),
  audio: (id: string) => invoke<ArrayBuffer>("recording_audio", { id }),
  copy: (id: string, side: "original" | "final", text: string) => invoke<void>("copy_result", { id, side, text }),
  inputDevices: () => invoke<[InputDevice[], "granted" | "denied" | "prompt" | "unknown"]>("input_devices"),
  testMicrophone: (device: string | null) => invoke<InputDevice>("test_microphone", { device }),
  status: () => invoke<Status>("status"),
  cancelActive: () => invoke<void>("cancel_active"),
  settings: () => invoke<Settings>("get_settings"),
  saveSettings: (settings: Settings) => invoke<void>("save_settings", { settings }),
  signIn: () => invoke<void>("sign_in"),
  signOut: () => invoke<void>("sign_out"),
  setShortcutMode: (mode: "record" | "global") => invoke<void>("set_shortcut_mode", { mode }),
  requestMicrophone: () => invoke<void>("request_microphone"),
  requestAccessibility: () => invoke<void>("request_accessibility"),
};

export function onUiEvent(handler: (event: UiEvent) => void): Promise<UnlistenFn> {
  return listen<UiEvent>("duma://ui", (e) => handler(e.payload));
}
