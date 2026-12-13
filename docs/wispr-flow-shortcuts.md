# Wispr Flow shortcuts on Mac

Snapshot before moving shortcuts to Duma, 2026-12-13. Wispr Flow `1.6.1818`.
Defaults come from this build’s Mac reset and Transform definitions. The saved
column comes from `prefs.user.shortcuts` in Flow’s local `config.json`.
“Right” matters. Other saved modifier keys use the left key.

| Global action | Mac default | Saved on this Mac |
| --- | --- | --- |
| Push to talk | Fn | Fn or Right ⌘ + Right ⌥ |
| Hands-free | Fn + Space | Fn + Space or Right ⌥ + Space + period |
| Command Mode | ⌃ Fn | ⌃ Fn |
| Cancel | Esc | Esc |
| Paste last transcript | ⌃ ⌘ V | ⌃ ⌘ V |
| Copy last transcript | ⌃ ⌘ C | ⌃ ⌘ C |
| Polish | ⌥ 1 | ⌥ 1 |
| Prompt Engineer | ⌥ 2 | ⌥ 2 |
| Custom Transform 2 | Unassigned (suggested ⌥ 3) | ⌘ ⌥ U |
| Custom Transform 3 | Unassigned | ⌘ ⌥ M |
| View changes | ⌥ O | ⌘ ⌥ O |
| Scratchpad | ⌥ S | ⌥ S |
| Notetaker | ⌥ M when available | Removed |
| Focus Mode | ⌥ F when enabled | Disabled |
| Press Enter, remaining custom Transforms and mouse buttons | Unassigned | Unassigned |

Double-tapping Push to talk also starts hands-free mode. Feature shortcuts
depend on the enabled features. The optional mouse preset uses Mouse 4 for
hands-free and Mouse 5 for Enter. App menu commands are outside this global map.

## Restore individual bindings

Open [Flow → Shortcuts](https://docs.wisprflow.ai/articles/2612050838-supported-unsupported-keyboard-hotkey-shortcuts).
Replace a binding by clicking it, or use **+** to restore a second one.
Check the saved keys after each change. Use **Transforms** for custom slots.
Avoid **Reset to default** because it discards custom bindings immediately.

This is the complete saved map of 14 bindings for 12 actions. It omits all
account data, prompt content and transcripts. Use it for comparison only.

```json
{
  "53": "dismiss",
  "63": "ptt",
  "49+63": "popo",
  "59+63": "lens",
  "18+58": "polish",
  "19+58": "polish_prompt_1",
  "55+59+9": "paste_last_text",
  "55+59+8": "copy_last_text",
  "1+58": "open_scratchpad",
  "31+55+58": "view_diff",
  "32+55+58": "polish_prompt_2",
  "47+49+61": "popo",
  "54+61": "ptt",
  "46+55+58": "polish_prompt_3"
}
```
