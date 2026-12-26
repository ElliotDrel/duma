import type { Status } from "./api";
import type { Page } from "./History";

// Opening Duma during sign-in must keep following setup. An explicit page still wins.
export function requestedPage(current: Page | null, target: Page) {
  return current === null && target === "history" ? null : target;
}

export function nextStep(status: Status, mac: boolean, microphoneReady: boolean | null) {
  if (!status.signed_in) return "sign-in";
  if (microphoneReady === null) return "loading";
  if (!microphoneReady) return "microphone";
  if (mac && !status.accessibility_trusted) return "accessibility";
  if (!status.listener_running) return "shortcuts";
  // Conflicting or intentionally unbound shortcuts have their own direct repair controls.
  return "ready";
}
