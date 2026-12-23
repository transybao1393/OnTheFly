// Contract between the web UI and the Rust shell (src-tauri).
// Types mirror crates/onthefly-types/src/lib.rs. Keep the two in step.

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { Lang } from "./strings";

// ------------------------------------------------------------------ types

export type SessionState = "idle" | "running" | "paused" | "stopped";

export interface SessionStatus {
  state: SessionState;
  actions_taken: number;
}

export type SessionEvent =
  | { kind: "run_started"; run_id: string; prompt: string }
  | { kind: "assistant_text"; run_id: string; text: string }
  | { kind: "observed"; app: string; window_title: string; with_screenshot: boolean; elements: number }
  | { kind: "action_started"; summary: string; intent: string | null }
  /** Where a pointer action is about to land (fractions of a display). The bar can ignore it; the overlay uses `pointer://move`. */
  | { kind: "pointer"; display: number; x: number; y: number; pointer: PointerKind }
  | { kind: "action_finished"; summary: string; ok: boolean; message: string }
  | { kind: "status_changed"; status: SessionStatus }
  | { kind: "run_finished"; run_id: string; ok: boolean; message: string; cost_usd: number | null }
  | { kind: "error"; message: string };

export type PointerKind = "move" | "click" | "press" | "release" | "drag" | "scroll";

/** "ghost": OnTheFly shows its own pointer and leaves yours alone where it can. "real": it drives your pointer. */
export type PointerMode = "ghost" | "real";

/** A shortcut the user taught OnTheFly. `app` empty means every application. `keys` like "cmd+shift+g". */
export interface CustomShortcut {
  app: string;
  keys: string;
  action: string;
}

export interface ConfirmRequest {
  id: string;
  summary: string;
  reason: string;
  intent: string | null;
  action: unknown;
}

export type PermissionKind = "screen_recording" | "accessibility" | "microphone";

export interface PermissionState {
  screen_recording: boolean;
  accessibility: boolean;
  microphone: boolean;
}

export type ProviderKind = "claude_code" | "anthropic_api" | "openai";
export type ConfirmMode = "risky_only" | "every_action";

export interface Settings {
  provider: ProviderKind;
  anthropic_model: string;
  claude_code_model: string;
  /** Address of the OpenAI-compatible server; empty for OpenAI's own. */
  openai_base_url: string;
  /** Model for the OpenAI-compatible provider; empty for its default. */
  openai_model: string;
  confirm_mode: ConfirmMode;
  bar_hotkey: string;
  talk_hotkey: string;
  voice_model: string;
  voice_language: string;
  mcp_port: number;
  blocked_apps: string[];
  /** Interface language: "auto" (follow the system), "en", "vi" or "ja". */
  ui_language: string;
  pointer_mode: PointerMode;
  /** Name of the microphone to record from; "" for the system's default input. */
  voice_microphone: string;
  /** After a spoken request has been carried out, listen for the next one without a press. */
  voice_hands_free: boolean;
  /** The user's own names for speech recognition to expect (apps, sites, people): one per line or separated by commas. The shell uses at most 40 names of 40 characters. */
  voice_names: string;
  /** Set by the shell once the user has chosen a speech language or skipped voice setup. Pass it back unchanged. */
  voice_setup_done: boolean;
  custom_shortcuts: CustomShortcut[];
}

/** A voice model download started by choosing a speech language, while it is running. */
export interface VoiceSetup {
  id: string;
  received: number;
  total: number;
}

export interface VoiceModelInfo {
  id: string;
  name: string;
  size_mb: number;
  multilingual: boolean;
  downloaded: boolean;
  note: string;
}

export interface LearnedPlace {
  /** The site's host, or the application's name. */
  name: string;
  /** What kind of place it is, in OnTheFly's own (English) words. */
  kind: string;
  is_site: boolean;
}

export interface McpInfo {
  url: string;
  /** Ready-to-paste command that registers OnTheFly with Claude Code. */
  claude_command: string;
  /** Whether the `claude` CLI was found on this machine. */
  claude_found: boolean;
  /** How to connect other programs to OnTheFly's tools. */
  clients: McpClient[];
}

export interface McpClient {
  id: string;
  /** The program's name; empty for the "another program" entry. */
  name: string;
  /** command: run `text` in a terminal. file: add `text` to `file`. manual: enter the values by hand. */
  kind: "command" | "file" | "manual";
  file: string;
  text: string;
}

export interface AppInfo {
  version: string;
  /** The resolved interface language (the `ui_language` setting, or the system language when it is "auto"). */
  lang: Lang;
  platform: "macos" | "windows" | "linux";
}

// --------------------------------------------------------------- commands

export const api = {
  appInfo: () => invoke<AppInfo>("app_info"),

  getSettings: () => invoke<Settings>("get_settings"),
  saveSettings: (settings: Settings) => invoke<void>("save_settings", { settings }),
  /** The key goes to the OS keychain. It can be set and cleared, never read back. */
  setApiKey: (key: string) => invoke<void>("set_api_key", { key }),
  hasApiKey: () => invoke<boolean>("has_api_key"),
  setOpenAiKey: (key: string) => invoke<void>("set_openai_key", { key }),
  hasOpenAiKey: () => invoke<boolean>("has_openai_key"),

  getPermissions: () => invoke<PermissionState>("get_permissions"),
  openPermissionSettings: (kind: PermissionKind) => invoke<void>("open_permission_settings", { kind }),

  /** Starts a run with the configured provider. Resolves with the run id at once; progress arrives as events. */
  submitPrompt: (text: string) => invoke<string>("submit_prompt", { text }),
  getStatus: () => invoke<SessionStatus>("get_status"),
  stopSession: () => invoke<void>("stop_session"),
  resumeSession: () => invoke<void>("resume_session"),
  confirmResponse: (id: string, approved: boolean) => invoke<void>("confirm_response", { id, approved }),
  /** Recent events, oldest first (bounded buffer kept by the shell). */
  getActionLog: () => invoke<SessionEvent[]>("get_action_log"),

  /** Push-to-talk: start opens the microphone, stop closes it and resolves with the transcript. */
  voiceStart: () => invoke<void>("voice_start"),
  /** `listenOn`: open the microphone again at once, before the words are recognised, so the next sentence is not cut. */
  voiceStop: (listenOn = false) => invoke<string>("voice_stop", { listenOn }),
  voiceCancel: () => invoke<void>("voice_cancel"),
  voiceModels: () => invoke<VoiceModelInfo[]>("voice_models"),
  voiceDownloadModel: (id: string) => invoke<void>("voice_download_model", { id }),
  voiceDeleteModel: (id: string) => invoke<void>("voice_delete_model", { id }),
  /**
   * Resolves when the person has stopped talking: "ended" (they spoke, then paused: call voiceStop now),
   * "silent" (nobody spoke: cancel), or "gone" (the recording ended some other way: do nothing).
   */
  /** The microphones the system offers, the system default first. */
  voiceMicrophones: () => invoke<{ name: string; default: boolean }[]>("voice_microphones"),
  /** Rejects with a message when the microphone turns out to deliver no sound at all. */
  voiceUntilSilence: () => invoke<"ended" | "silent" | "gone">("voice_until_silence"),
  /**
   * The user chose the language they will speak: "auto" (several languages) or a two-letter code ("vi", "en", "ja", ...).
   * The shell saves it as `voice_language`, selects the model for it, and downloads that model if it is missing.
   * Progress arrives as `voice://setup` and `voice://download`. Also marks voice setup as done.
   */
  voiceChooseLanguage: (language: string) => invoke<void>("voice_choose_language", { language }),
  /** Which model a language would use, to show "this will download N MB" before the user chooses. */
  voiceRecommendation: (language: string) =>
    invoke<{ id: string; size_mb: number; downloaded: boolean }>("voice_recommendation", { language }),
  /** The user does not want voice for now: stop showing the first-launch question. */
  voiceSkipSetup: () => invoke<void>("voice_skip_setup"),
  /** The language-driven download in progress, or null. Progress also arrives as `voice://download` events. */
  voiceSetupStatus: () => invoke<VoiceSetup | null>("voice_setup_status"),
  /** Cancel the language-driven download. */
  voiceCancelSetup: () => invoke<void>("voice_cancel_setup"),

  getMcpInfo: () => invoke<McpInfo>("get_mcp_info"),

  /** Sites and apps OnTheFly has noted the purpose of on this computer. */
  learnedPlaces: () => invoke<LearnedPlace[]>("learned_places"),
  forgetPlaces: () => invoke<void>("forget_places"),

  openSettingsWindow: () => invoke<void>("open_settings_window"),
  hideBar: () => invoke<void>("hide_bar"),
  /** The pointer went down on a drag area: the shell moves the bar with the pointer until `barDragEnd` or the button is released. */
  /** A short label for the diagnostic log (which control did what). Never user content. */
  trace: (what: string) => invoke<void>("ui_trace", { what }).catch(() => undefined),
  barDragStart: () => invoke<void>("bar_drag_start"),
  barDragEnd: () => invoke<void>("bar_drag_end"),
  quit: () => invoke<void>("quit_app"),
};

// ----------------------------------------------------------------- events

export const events = {
  onSessionEvent: (cb: (e: SessionEvent) => void): Promise<UnlistenFn> =>
    listen<SessionEvent>("session://event", (e) => cb(e.payload)),
  onConfirmRequest: (cb: (r: ConfirmRequest) => void): Promise<UnlistenFn> =>
    listen<ConfirmRequest>("confirm://request", (e) => cb(e.payload)),
  /** The request was answered or timed out elsewhere; remove its card. */
  onConfirmClosed: (cb: (id: string) => void): Promise<UnlistenFn> =>
    listen<string>("confirm://closed", (e) => cb(e.payload)),
  onDownloadProgress: (cb: (p: { id: string; received: number; total: number }) => void): Promise<UnlistenFn> =>
    listen<{ id: string; received: number; total: number }>("voice://download", (e) => cb(e.payload)),
  /**
   * The language-driven voice download changed state. "started" and
   * "done" need no message; "failed" carries one in the interface language.
   * After "done", "cancelled" or "failed", `voiceSetupStatus` returns null.
   */
  onVoiceSetup: (
    cb: (p: { id: string; state: "started" | "done" | "cancelled" | "failed"; message: string | null }) => void,
  ): Promise<UnlistenFn> =>
    listen<{ id: string; state: "started" | "done" | "cancelled" | "failed"; message: string | null }>(
      "voice://setup",
      (e) => cb(e.payload),
    ),
  /** Talk hotkey pressed (true) or released (false). The shell has already started or stopped recording. */
  onTalkKey: (cb: (down: boolean) => void): Promise<UnlistenFn> =>
    listen<boolean>("voice://talk-key", (e) => cb(e.payload)),
  /** What has been said so far in the recording in progress. Replaces the previous one; the final text arrives separately. */
  onVoicePartial: (cb: (text: string) => void): Promise<UnlistenFn> =>
    listen<string>("voice://partial", (e) => cb(e.payload)),
  /** Transcript from a talk-hotkey recording, ready to show and submit. */
  onTranscript: (cb: (text: string) => void): Promise<UnlistenFn> =>
    listen<string>("voice://transcript", (e) => cb(e.payload)),
  /** Settings were saved (from any window). Payload: the new settings plus the resolved interface language. */
  onSettingsChanged: (cb: (p: { settings: Settings; lang: Lang }) => void): Promise<UnlistenFn> =>
    listen<{ settings: Settings; lang: Lang }>("settings://changed", (e) => cb(e.payload)),
  /**
   * Overlay window only. Move the ghost pointer to (x, y), given as fractions
   * (0..1) of the overlay window, which the shell has laid over the display.
   */
  onGhostPointer: (cb: (p: { x: number; y: number; pointer: PointerKind }) => void): Promise<UnlistenFn> =>
    listen<{ x: number; y: number; pointer: PointerKind }>("pointer://move", (e) => cb(e.payload)),
  /** Overlay window only. The run ended or paused: fade the ghost pointer out. The shell hides the window shortly after. */
  onGhostPointerHide: (cb: () => void): Promise<UnlistenFn> => listen("pointer://hide", () => cb()),
  /** The bar was shown by the global hotkey: focus the input. */
  onBarShown: (cb: () => void): Promise<UnlistenFn> => listen("bar://shown", () => cb()),
  /** "Talk to OnTheFly" was picked from the menu bar / tray icon, right after the bar was shown: start listening. */
  onBarTalk: (cb: () => void): Promise<UnlistenFn> => listen("bar://talk", () => cb()),
  /**
   * The bar became a quick box hanging from the menu bar / tray icon (`x`:
   * where the icon's centre is, in CSS pixels from the window's left edge;
   * `above`: the box sits above the icon), or went back on screen (`null`).
   */
  onBarQuick: (cb: (quick: { x: number; above: boolean } | null) => void): Promise<UnlistenFn> =>
    listen<{ x: number; above: boolean } | null>("bar://quick", (e) => cb(e.payload)),
};

// ------------------------------------------------------------------------
// ADDITIONS proposed by the web UI (not in the original contract).
// Nothing above this line was changed.
// ------------------------------------------------------------------------

export type SettingsSection = "connection" | "voice" | "safety" | "shortcuts" | "permissions" | "about";

export const apiAdditions = {
  /**
   * Same command as `api.openSettingsWindow`, with one optional argument so a
   * first-run hint can open settings at the right place. The shell should
   * load `settings.html#<section>` when it creates the window; when the
   * window already exists it should focus it and emit `settings://navigate`
   * to it with the section name. A shell that ignores `section` still works.
   */
  openSettingsAt: (section: SettingsSection) => invoke<void>("open_settings_window", { section }),
};

export const eventAdditions = {
  /** Sent to an already-open settings window to switch section. Payload: a SettingsSection. */
  onSettingsNavigate: (cb: (section: string) => void): Promise<UnlistenFn> =>
    listen<string>("settings://navigate", (e) => cb(e.payload)),
};
