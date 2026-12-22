// A small "press the new shortcut" field for the settings window.
// Produces strings in the same form as the defaults in onthefly-types
// ("Ctrl+Space", "Ctrl+Shift+Space"): modifiers Ctrl, Alt, Shift, Cmd in that
// order, then one key.

import { h } from "./dom";
import { t } from "./strings";

const NAMED: Record<string, string> = {
  Space: "Space",
  Enter: "Enter",
  Tab: "Tab",
  Backspace: "Backspace",
  Delete: "Delete",
  Insert: "Insert",
  Home: "Home",
  End: "End",
  PageUp: "PageUp",
  PageDown: "PageDown",
  ArrowUp: "Up",
  ArrowDown: "Down",
  ArrowLeft: "Left",
  ArrowRight: "Right",
  Minus: "-",
  Equal: "=",
  Comma: ",",
  Period: ".",
  Slash: "/",
  Backslash: "\\",
  Semicolon: ";",
  Quote: "'",
  BracketLeft: "[",
  BracketRight: "]",
  Backquote: "`",
};

/** The key part of a shortcut from a physical key code, or null for modifiers and unknown keys. */
function keyName(code: string): string | null {
  if (/^Key[A-Z]$/.test(code)) return code.slice(3);
  if (/^Digit[0-9]$/.test(code)) return code.slice(5);
  if (/^F([1-9]|1[0-9]|2[0-4])$/.test(code)) return code;
  return NAMED[code] ?? null;
}

export function shortcutFromEvent(e: KeyboardEvent): { value: string | null; needsModifier: boolean } {
  const key = keyName(e.code);
  if (!key) return { value: null, needsModifier: false };
  const mods: string[] = [];
  if (e.ctrlKey) mods.push("Ctrl");
  if (e.altKey) mods.push("Alt");
  if (e.shiftKey) mods.push("Shift");
  if (e.metaKey) mods.push("Cmd");
  const isFunctionKey = /^F\d+$/.test(key);
  if (mods.length === 0 && !isFunctionKey) return { value: null, needsModifier: true };
  return { value: [...mods, key].join("+"), needsModifier: false };
}

// Key names the automation engine understands (onthefly-types `keys::parse_combo`).
const ENGINE_NAMED: Record<string, string> = {
  Space: "space",
  Enter: "enter",
  Tab: "tab",
  Backspace: "backspace",
  Delete: "delete",
  Home: "home",
  End: "end",
  PageUp: "pageup",
  PageDown: "pagedown",
  ArrowUp: "up",
  ArrowDown: "down",
  ArrowLeft: "left",
  ArrowRight: "right",
  Minus: "minus",
  Equal: "=",
  Comma: "comma",
  Period: "period",
  Slash: "slash",
  Backslash: "\\",
  Semicolon: ";",
  Quote: "'",
  BracketLeft: "[",
  BracketRight: "]",
  Backquote: "`",
};

/**
 * The lower-case form the engine uses for shortcuts it presses inside apps:
 * "cmd+shift+g". Modifiers in the order cmd, ctrl, alt, shift; the Windows
 * key counts as cmd. A key on its own ("f5") is allowed here.
 */
export function engineShortcutFromEvent(e: KeyboardEvent): { value: string | null; needsModifier: boolean } {
  let key: string | null = null;
  if (/^Key[A-Z]$/.test(e.code)) key = e.code.slice(3).toLowerCase();
  else if (/^Digit[0-9]$/.test(e.code)) key = e.code.slice(5);
  else if (/^F([1-9]|1[0-9]|2[0-4])$/.test(e.code)) key = e.code.toLowerCase();
  else key = ENGINE_NAMED[e.code] ?? null;
  if (!key) return { value: null, needsModifier: false };
  const mods: string[] = [];
  if (e.metaKey) mods.push("cmd");
  if (e.ctrlKey) mods.push("ctrl");
  if (e.altKey) mods.push("alt");
  if (e.shiftKey) mods.push("shift");
  return { value: [...mods, key].join("+"), needsModifier: false };
}

export interface HotkeyField {
  set(value: string): void;
  /** Re-render the field's own text after a language change. */
  refresh(): void;
}

/** Builds the field inside `host`. `onChange` is called with the new shortcut. */
export function hotkeyField(
  host: HTMLElement,
  onChange: (value: string) => void,
  format: "global" | "engine" = "global",
): HotkeyField {
  let current = "";
  let recording = false;

  const labelledBy = host.dataset.labelledby;
  const value = h("span", { class: "hotkey-value", role: "status", "aria-live": "polite" });
  const button = h("button", { type: "button", class: "btn" }, t("hotkey.change"));
  if (labelledBy) {
    button.id = `${host.id}-button`;
    button.setAttribute("aria-labelledby", `${button.id} ${labelledBy}`);
  }
  const msg = h("span", { class: "hotkey-msg" });
  host.append(value, button, msg);

  const show = () => {
    value.textContent = recording ? "…" : current || t("hotkey.none");
    if (recording) host.dataset.recording = "";
    else delete host.dataset.recording;
  };

  const stop = () => {
    if (!recording) return;
    recording = false;
    msg.textContent = "";
    show();
  };

  button.addEventListener("click", () => {
    recording = !recording;
    msg.textContent = recording ? t("hotkey.recording") : "";
    show();
  });
  button.addEventListener("blur", stop);

  // Only listens while the button has focus, and only acts while recording,
  // so Tab and everything else work normally the rest of the time.
  button.addEventListener("keydown", (e) => {
    if (!recording) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.key === "Escape") {
      stop();
      return;
    }
    const r = format === "engine" ? engineShortcutFromEvent(e) : shortcutFromEvent(e);
    if (r.needsModifier) {
      msg.textContent = t("hotkey.needModifier");
      return;
    }
    if (!r.value) return; // a modifier on its own: keep waiting
    current = r.value;
    stop();
    onChange(current);
  });

  show();
  return {
    set(v: string) {
      current = v;
      show();
    },
    refresh() {
      button.textContent = t("hotkey.change");
      msg.textContent = recording ? t("hotkey.recording") : "";
      show();
    },
  };
}
