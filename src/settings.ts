// The settings window (label "settings"). A normal window the shell creates
// on demand and destroys on close, so nothing here needs to be long-lived.
// No polling: permissions and connection status refresh when the window
// regains focus.

import { openUrl } from "@tauri-apps/plugin-opener";
import {
  api,
  eventAdditions,
  events,
  type AppInfo,
  type ConfirmMode,
  type CustomShortcut,
  type LearnedPlace,
  type McpInfo,
  type PermissionKind,
  type PermissionState,
  type PointerMode,
  type ProviderKind,
  type Settings,
  type SettingsSection,
  type VoiceModelInfo,
} from "./api";
import { $, ensureBackend, errorText, h } from "./dom";
import { hotkeyField, type HotkeyField } from "./hotkey";
import {
  applyStrings,
  formatNumber,
  getLang,
  hasString,
  isLang,
  REPO_URL,
  setLang,
  SPEECH_LANGUAGES_FIRST,
  SPEECH_LANGUAGES_REST,
  t,
  UI_LANGUAGES,
  type Lang,
  type StringId,
} from "./strings";

// Shortcuts are not a user's job: OnTheFly ships them and learns the rest
// from each app's menus. The old "add your own" page is no longer reachable;
// shortcuts saved with it earlier are still honoured.
const SECTIONS: SettingsSection[] = ["connection", "voice", "safety", "permissions", "about"];
const MAX_SHORTCUTS = 200;
const MAX_SHORTCUT_APP = 80;
const MAX_SHORTCUT_ACTION = 120;
const SAVE_DELAY_MS = 400;

/** Models that are not accurate enough for Vietnamese, and the one that is (measured on this project).
 *  Japanese is treated the same way: the small models are weak for it too. */
const WEAK_FOR_DEMANDING = ["tiny", "base"];
const BEST_FOR_DEMANDING = "large-v3-turbo";
/** Speech languages that need the large model, with their own warning and badge. */
const DEMANDING: Record<string, { warning: StringId; badge: StringId }> = {
  vi: { warning: "voice.language.viWeakModelWarning", badge: "voice.model.recommendedVi" },
  ja: { warning: "voice.language.jaWeakModelWarning", badge: "voice.model.recommendedJa" },
};

let settings: Settings | null = null;
let info: AppInfo | null = null;
let models: VoiceModelInfo[] = [];
const downloading = new Map<string, { received: number; total: number }>();
const modelErrors = new Map<string, string>();
let hasKey = false;
let hasOpenAiKey = false;
let openAiKeyMessage: StringId | null = null;
let keyMessage: StringId | null = null;
let mcp: McpInfo | null = null;
let mcpError = "";
let perms: PermissionState | null = null;
/** The model being downloaded because a speech language was chosen (here or in the bar). */
let autoSetupId: string | null = null;
/** Which model the current speech language uses, as the shell reports it. */
let rec: { id: string; size_mb: number; downloaded: boolean } | null = null;
/** Why the last language-driven download failed (null: it did not). */
let setupFailed: string | null = null;
let recPercent = -1;
let talkHotkey: HotkeyField;
let shortcutKeys: HotkeyField;
let pendingShortcutKeys = "";
let shortcutError: { id: StringId; params?: Record<string, string | number> } | null = null;
let barHotkey: HotkeyField;

// ----------------------------------------------------------------- saving

let saveTimer: number | undefined;

type SaveState = { id: "settings.saved" | "settings.saving" } | { id: "settings.saveFailed"; message: string } | null;
let saveState: SaveState = null;

function setSaveState(next: SaveState): void {
  saveState = next;
  const el = $("save-state");
  el.textContent = !next ? "" : next.id === "settings.saveFailed" ? t(next.id, { message: next.message }) : t(next.id);
  if (next?.id === "settings.saveFailed") el.dataset.error = "";
  else delete el.dataset.error;
}

function flushSave(): void {
  if (saveTimer === undefined || !settings) return;
  clearTimeout(saveTimer);
  saveTimer = undefined;
  api.saveSettings(settings).then(
    () => setSaveState({ id: "settings.saved" }),
    (e) => setSaveState({ id: "settings.saveFailed", message: errorText(e) }),
  );
}

/** Apply a change and save shortly after (one timer, only while a save is pending). */
function change(mutate: (s: Settings) => void): void {
  if (!settings) return;
  mutate(settings);
  setSaveState({ id: "settings.saving" });
  clearTimeout(saveTimer);
  saveTimer = window.setTimeout(flushSave, SAVE_DELAY_MS);
}

// ------------------------------------------------------------- navigation

function showSection(name: string): void {
  const section = (SECTIONS as string[]).includes(name) ? name : "connection";
  for (const s of SECTIONS) $(`section-${s}`).hidden = s !== section;
  for (const a of document.querySelectorAll<HTMLAnchorElement>(".sidebar a")) {
    if (a.dataset.section === section) a.setAttribute("aria-current", "page");
    else a.removeAttribute("aria-current");
  }
  $("content").scrollTop = 0;
}

// ------------------------------------------------------------- connection

function renderProviderPanels(): void {
  if (!settings) return;
  $("panel-claude-code").hidden = settings.provider !== "claude_code";
  $("panel-api").hidden = settings.provider !== "anthropic_api";
  $("panel-openai").hidden = settings.provider !== "openai";
}

/** The chosen program's instructions: what to copy and where it goes. */
function renderClient(): void {
  const select = $<HTMLSelectElement>("mcp-client");
  const clients = mcp?.clients ?? [];
  const chosen = select.value;
  select.replaceChildren(
    ...clients.map((c) => {
      const option = document.createElement("option");
      option.value = c.id;
      option.textContent = c.name || t("conn.others.other");
      return option;
    }),
  );
  const client = clients.find((c) => c.id === chosen) ?? clients[0];
  if (!client) {
    $("cc-command-label").textContent = "";
    $("cc-command").textContent = "";
    return;
  }
  select.value = client.id;
  $("cc-command-label").textContent =
    client.kind === "command" ? t("conn.others.command") : client.kind === "file" ? t("conn.others.file", { file: client.file }) : t("conn.others.manual");
  $("cc-command").textContent = client.text;
}

function renderConnection(): void {
  const status = $("cc-status");
  if (!mcp) {
    status.textContent = mcpError;
    status.dataset.tone = "warn";
    return;
  }
  status.textContent = t(mcp.claude_found ? "conn.cc.found" : "conn.cc.missing");
  status.dataset.tone = mcp.claude_found ? "ok" : "warn";
  $("cc-url").textContent = mcp.url;
  renderClient();
}

async function refreshConnection(): Promise<void> {
  try {
    mcp = await api.getMcpInfo();
  } catch (e) {
    mcp = null;
    mcpError = errorText(e);
  }
  renderConnection();
}

function renderKeyState(): void {
  $("key-state").textContent = t(keyMessage ?? (hasKey ? "conn.api.saved" : "conn.api.none"));
  $("key-remove").hidden = !hasKey;
  $("openai-key-state").textContent = t(openAiKeyMessage ?? (hasOpenAiKey ? "conn.api.saved" : "conn.api.none"));
  $("openai-key-remove").hidden = !hasOpenAiKey;
}

async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    // Fall back to selecting the text and asking the webview to copy it.
    const range = document.createRange();
    range.selectNodeContents($("cc-command"));
    const sel = getSelection();
    sel?.removeAllRanges();
    sel?.addRange(range);
    try {
      return document.execCommand("copy");
    } catch {
      return false;
    }
  }
}

function wireConnection(): void {
  for (const radio of document.querySelectorAll<HTMLInputElement>('input[name="provider"]')) {
    radio.addEventListener("change", () => {
      if (!radio.checked) return;
      change((s) => (s.provider = radio.value as ProviderKind));
      renderProviderPanels();
    });
  }

  $("cc-copy").addEventListener("click", async () => {
    const ok = await copyText($("cc-command").textContent ?? "");
    $("cc-copy-state").textContent = t(ok ? "conn.copied" : "conn.copyFailed");
  });

  const keyInput = $<HTMLInputElement>("api-key");
  $("key-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    const key = keyInput.value.trim();
    if (!key) return;
    try {
      await api.setApiKey(key);
      keyInput.value = ""; // never keep or show the key
      hasKey = true;
      keyMessage = null;
      renderKeyState();
    } catch (err) {
      $("key-state").textContent = t("conn.api.failed", { message: errorText(err) });
    }
  });
  $("key-remove").addEventListener("click", async () => {
    try {
      await api.setApiKey("");
      hasKey = false;
      keyMessage = "conn.api.removed";
      renderKeyState();
      keyInput.focus();
    } catch (err) {
      $("key-state").textContent = t("conn.api.failed", { message: errorText(err) });
    }
  });

  const ccModel = $<HTMLInputElement>("cc-model");
  ccModel.addEventListener("input", () => change((s) => (s.claude_code_model = ccModel.value.trim())));
  const model = $<HTMLInputElement>("api-model");
  model.addEventListener("input", () => change((s) => (s.anthropic_model = model.value.trim())));

  $("mcp-client").addEventListener("change", () => {
    $("cc-copy-state").textContent = "";
    renderClient();
  });

  const openAiKey = $<HTMLInputElement>("openai-key");
  $("openai-key-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    const key = openAiKey.value.trim();
    if (!key) return;
    try {
      await api.setOpenAiKey(key);
      openAiKey.value = ""; // never keep or show the key
      hasOpenAiKey = true;
      openAiKeyMessage = null;
      renderKeyState();
    } catch (err) {
      $("openai-key-state").textContent = t("conn.api.failed", { message: errorText(err) });
    }
  });
  $("openai-key-remove").addEventListener("click", async () => {
    try {
      await api.setOpenAiKey("");
      hasOpenAiKey = false;
      openAiKeyMessage = "conn.api.removed";
      renderKeyState();
      openAiKey.focus();
    } catch (err) {
      $("openai-key-state").textContent = t("conn.api.failed", { message: errorText(err) });
    }
  });
  const openAiUrl = $<HTMLInputElement>("openai-url");
  openAiUrl.addEventListener("input", () => change((s) => (s.openai_base_url = openAiUrl.value.trim())));
  const openAiModel = $<HTMLInputElement>("openai-model");
  openAiModel.addEventListener("input", () => change((s) => (s.openai_model = openAiModel.value.trim())));
}

// ------------------------------------------------------------------ voice

function sizeText(mb: number): string {
  return mb >= 1000
    ? t("voice.model.size.gb", { size: formatNumber(mb / 1000, 1) })
    : t("voice.model.size.mb", { size: formatNumber(mb) });
}

function percent(p: { received: number; total: number }): number {
  return p.total > 0 ? Math.min(100, Math.floor((p.received / p.total) * 100)) : 0;
}

/** The demanding language the person will be speaking (Vietnamese or
 *  Japanese), or null: chosen outright, or left on automatic while the
 *  interface itself is in that language. */
function demandingSpeech(): { warning: StringId; badge: StringId } | null {
  const v = settings?.voice_language;
  const code = v === "auto" ? getLang() : (v ?? "");
  return Object.prototype.hasOwnProperty.call(DEMANDING, code) ? DEMANDING[code] : null;
}

function modelNote(m: VoiceModelInfo): string {
  const id = `voice.note.${m.id}`;
  return hasString(id) ? t(id) : m.note; // unknown model: fall back to the shell's note
}

function updateLanguageWarning(): void {
  if (!settings) return;
  const chosen = models.find((m) => m.id === settings?.voice_model);
  const lang = settings.voice_language;
  const demanding = demandingSpeech();
  const weakForVi = demanding !== null && WEAK_FOR_DEMANDING.includes(settings.voice_model);
  const weak = $("voice-vi-warning");
  weak.hidden = !weakForVi;
  if (demanding) {
    // One element serves both languages; data-i18n keeps it right across a language switch.
    weak.dataset.i18n = demanding.warning;
    weak.textContent = t(demanding.warning);
  }
  // That warning already covers an English-only model; do not show both.
  $("voice-language-warning").hidden =
    weakForVi || !(chosen && !chosen.multilingual && lang !== "en" && lang !== "auto");
}

function renderModels(): void {
  const list = $("voice-models");
  if (models.length === 0) {
    list.replaceChildren();
    return;
  }
  list.replaceChildren(
    ...models.map((m) => {
      const li = h("li", { "data-model": m.id });
      const radio = h("input", {
        type: "radio",
        name: "voice-model",
        value: m.id,
        "aria-label": t("voice.model.use", { name: m.name }),
        disabled: !m.downloaded,
      });
      radio.checked = m.downloaded && settings?.voice_model === m.id;
      radio.addEventListener("change", () => {
        if (!radio.checked) return;
        change((s) => (s.voice_model = m.id));
        updateLanguageWarning();
        renderRec(); // the line under the language says when a model was chosen by hand
      });

      const main = h("div", { class: "row-main" });
      const title = h("div", { class: "row-title" });
      title.append(h("span", {}, m.name));
      const demanding = demandingSpeech();
      if (m.id === BEST_FOR_DEMANDING && demanding) {
        title.append(h("span", { class: "badge" }, t(demanding.badge)));
      }
      main.append(
        title,
        h(
          "div",
          { class: "row-meta" },
          [sizeText(m.size_mb), m.multilingual ? "" : t("voice.model.englishOnly"), modelNote(m)]
            .filter(Boolean)
            .join(" · "),
        ),
      );

      const side = h("div", { class: "row-side" });
      const progress = downloading.get(m.id);
      const error = modelErrors.get(m.id);
      if (progress) {
        const bar = h("progress", { max: "100", "aria-label": t("voice.model.progressLabel", { name: m.name }) });
        bar.value = percent(progress);
        const label = h("span", { class: "row-state" });
        label.textContent =
          progress.total > 0
            ? t("voice.model.downloading", { percent: percent(progress) })
            : t("voice.model.downloadingStart");
        side.append(label, bar);
        if (m.id === autoSetupId) {
          // Started by choosing a language, so it is cancelled through the same route.
          const cancel = h(
            "button",
            { type: "button", class: "btn btn-small", "aria-label": t("voice.model.cancelLabel", { name: m.name }) },
            t("voice.model.cancel"),
          );
          cancel.addEventListener("click", () => {
            api.voiceCancelSetup().catch((e) => {
              $("voice-models-state").textContent = errorText(e);
            });
          });
          side.append(cancel);
        }
      } else if (m.downloaded) {
        const del = h(
          "button",
          { type: "button", class: "btn btn-small btn-danger", "aria-label": t("voice.model.deleteLabel", { name: m.name }) },
          t("voice.model.delete"),
        );
        del.addEventListener("click", () => void deleteModel(m.id));
        side.append(h("span", { class: "row-state", "data-tone": "ok" }, t("voice.model.downloaded")), del);
      } else {
        const dl = h(
          "button",
          { type: "button", class: "btn btn-small", "aria-label": t("voice.model.downloadLabel", { name: m.name }) },
          t("voice.model.download"),
        );
        dl.addEventListener("click", () => void downloadModel(m.id));
        if (error) side.append(h("span", { class: "row-state", "data-tone": "error" }, t("voice.model.failed", { message: error })));
        side.append(dl);
      }

      // The radio alone is a 13px target: a label around it gives it a full-size one.
      const pick = h("label", { class: "row-pick" });
      pick.append(radio);
      li.append(pick, main, side);
      return li;
    }),
  );
  updateLanguageWarning();
  renderRec();
}

function modelName(id: string): string {
  return models.find((m) => m.id === id)?.name ?? id;
}

/** The line under the language select: which model it uses, its size, and the download when one is needed or running. */
function renderRec(): void {
  const text = $("voice-rec");
  const dl = $("voice-rec-download");
  const cancel = $("voice-rec-cancel");
  const bar = $<HTMLProgressElement>("voice-rec-progress");
  const err = $("voice-rec-error");
  const progress = autoSetupId ? downloading.get(autoSetupId) : undefined;
  let line = "";
  dl.hidden = true;
  cancel.hidden = !progress;
  bar.hidden = !progress;
  if (autoSetupId && progress) {
    const model = models.find((m) => m.id === autoSetupId);
    const name = modelName(autoSetupId);
    const pct = percent(progress);
    recPercent = pct;
    bar.value = pct;
    const mb = model?.size_mb ?? Math.round(progress.total / 1_000_000);
    line =
      progress.total > 0
        ? t("voice.rec.downloading", { name, percent: pct, size: sizeText(mb) })
        : t("voice.rec.starting", { name });
    cancel.setAttribute("aria-label", t("voice.model.cancelLabel", { name }));
  } else if (rec && settings) {
    const params = { name: modelName(rec.id), size: sizeText(rec.size_mb) };
    const chosen = models.find((m) => m.id === settings?.voice_model);
    if (chosen && chosen.downloaded && chosen.id !== rec.id) {
      line = t("voice.rec.override", { name: chosen.name });
    } else if (rec.downloaded) {
      line = t("voice.rec.downloaded", params);
    } else {
      line = t("voice.rec.needed", params);
      dl.hidden = false;
      dl.textContent = t(setupFailed !== null ? "voice.rec.retry" : "voice.model.download");
      dl.setAttribute("aria-label", t("voice.model.downloadLabel", { name: params.name }));
    }
  }
  if (text.textContent !== line) text.textContent = line;
  const failed = setupFailed !== null && !progress;
  err.hidden = !failed;
  err.textContent = failed ? t("voice.model.failed", { message: setupFailed ?? "" }) : "";
}

async function refreshRec(): Promise<void> {
  if (!settings) return;
  const language = settings.voice_language;
  const got = await api.voiceRecommendation(language).catch(() => null);
  if (settings.voice_language !== language) return; // changed again meanwhile
  rec = got;
  renderRec();
}

/** voice_language, voice_model and voice_setup_done are set by the shell when
 *  a language is chosen: take its values so a later save from this window
 *  cannot put old ones back. */
function adoptVoiceFields(from: Partial<Settings> | null | undefined): void {
  if (!settings || !from) return;
  if (typeof from.voice_setup_done === "boolean") settings.voice_setup_done = from.voice_setup_done;
  if (saveTimer !== undefined) return; // an edit made here is about to be saved; it wins
  if (typeof from.voice_language === "string" && from.voice_language !== settings.voice_language) {
    settings.voice_language = from.voice_language;
    setLanguageSelect(from.voice_language);
    void refreshRec();
  }
  if (typeof from.voice_model === "string") settings.voice_model = from.voice_model;
}

function setLanguageSelect(value: string): void {
  const select = $<HTMLSelectElement>("voice-language");
  if (![...select.options].some((o) => o.value === value)) select.append(h("option", { value }, value));
  select.value = value;
}

async function syncVoiceFromShell(): Promise<void> {
  adoptVoiceFields(await api.getSettings().catch(() => null));
  await loadModels();
  await refreshRec();
}

/** Choosing a speech language goes through the shell, which also selects the
 *  model for it and downloads that model if it is missing. */
function chooseSpeechLanguage(language: string): void {
  if (!settings) return;
  flushSave(); // nothing pending may overwrite what the shell is about to set
  settings.voice_language = language;
  setupFailed = null;
  rec = null;
  renderModels();
  void refreshRec();
  api.voiceChooseLanguage(language).then(
    () => void syncVoiceFromShell(),
    (e) => {
      setupFailed = errorText(e);
      void syncVoiceFromShell();
    },
  );
}

function onVoiceSetup(p: { id: string; state: "started" | "done" | "cancelled" | "failed"; message: string | null }): void {
  const focusInRow = Boolean(document.activeElement?.closest(`#voice-models li[data-model="${CSS.escape(p.id)}"]`));
  const focusOnCancel = document.activeElement === $("voice-rec-cancel");
  if (p.state === "started") {
    autoSetupId = p.id;
    setupFailed = null;
    recPercent = -1;
    modelErrors.delete(p.id);
    if (!downloading.has(p.id)) downloading.set(p.id, { received: 0, total: 0 });
    if (settings) settings.voice_setup_done = true;
    renderModels();
    // It may have been started from the bar: pick up the language it chose.
    void api.getSettings().then(adoptVoiceFields, () => undefined);
  } else {
    downloading.delete(p.id);
    autoSetupId = null;
    setupFailed = p.state === "failed" ? (p.message ?? "") : null;
    void syncVoiceFromShell().then(() => {
      // Only put focus back if the re-render dropped it; never pull it away
      // from wherever the person has moved on to.
      if (document.activeElement !== document.body) return;
      if (focusInRow) refocusRow(p.id);
      else if (focusOnCancel) $("voice-language").focus();
    });
  }
}

async function loadModels(): Promise<void> {
  try {
    models = await api.voiceModels();
    $("voice-models-state").textContent = models.length === 0 ? t("voice.models.empty") : "";
  } catch (e) {
    $("voice-models-state").textContent = t("voice.models.failed", { message: errorText(e) });
  }
  for (const m of models) if (m.downloaded) downloading.delete(m.id);
  renderModels();
}

async function downloadModel(id: string): Promise<void> {
  if (downloading.has(id)) return;
  downloading.set(id, { received: 0, total: 0 });
  modelErrors.delete(id);
  renderModels();
  refocusRow(id);
  try {
    // Resolves when the download has finished (or, if the shell returns at
    // once, the final progress event below finishes the job).
    await api.voiceDownloadModel(id);
    await loadModels();
    // A model fetched by hand becomes the one in use when the current one is unusable.
    const usable = models.some((m) => m.downloaded && m.id === settings?.voice_model);
    if (!usable && models.some((m) => m.downloaded && m.id === id)) {
      change((s) => (s.voice_model = id));
      renderModels();
    }
    void refreshRec();
  } catch (e) {
    downloading.delete(id);
    modelErrors.set(id, errorText(e));
    renderModels();
  }
  refocusRow(id);
}

async function deleteModel(id: string): Promise<void> {
  try {
    await api.voiceDeleteModel(id);
  } catch (e) {
    $("voice-models-state").textContent = t("voice.model.deleteFailed", { message: errorText(e) });
  }
  await loadModels();
  void refreshRec();
  refocusRow(id);
}

/** Rebuilding the list drops focus; put it back on the row that was acted on. */
function refocusRow(id: string): void {
  const row = document.querySelector<HTMLElement>(`#voice-models li[data-model="${CSS.escape(id)}"]`);
  row?.querySelector<HTMLElement>("button, input:not(:disabled)")?.focus();
}

function onDownloadProgress(p: { id: string; received: number; total: number }): void {
  const known = downloading.has(p.id);
  downloading.set(p.id, { received: p.received, total: p.total });
  if (p.total > 0 && p.received >= p.total) {
    void loadModels();
    return;
  }
  const row = document.querySelector<HTMLElement>(`#voice-models li[data-model="${CSS.escape(p.id)}"]`);
  const bar = row?.querySelector("progress");
  if (!known || !row || !bar) {
    renderModels(); // a download that started before this window opened
    return;
  }
  const pct = percent(p);
  if (p.id === autoSetupId && pct !== recPercent) renderRec();
  if (bar.value !== pct) {
    bar.value = pct;
    const label = row.querySelector(".row-state");
    if (label) label.textContent = t("voice.model.downloading", { percent: pct });
  }
}

function wireVoice(): void {
  const select = $<HTMLSelectElement>("voice-language");
  select.append(h("option", { value: "auto" }, t("voice.language.auto")));
  for (const [code, name] of SPEECH_LANGUAGES_FIRST) select.append(h("option", { value: code }, name));
  select.append(h("option", { disabled: true }, "──────────"));
  for (const [code, name] of SPEECH_LANGUAGES_REST) select.append(h("option", { value: code }, name));
  // Not saved with saveSettings: the shell must also switch (and maybe download) the model.
  select.addEventListener("change", () => chooseSpeechLanguage(select.value));
  $("voice-rec-download").addEventListener("click", () => {
    if (settings) chooseSpeechLanguage(settings.voice_language);
    $("voice-language").focus();
  });
  $("voice-rec-cancel").addEventListener("click", () => {
    api.voiceCancelSetup().catch((e) => {
      setupFailed = errorText(e);
      renderRec();
    });
  });
  talkHotkey = hotkeyField($("talk-hotkey"), (v) => change((s) => (s.talk_hotkey = v)));
}

// ----------------------------------------------------------------- safety

function renderBlocked(): void {
  if (!settings) return;
  const list = $("blocked-list");
  list.replaceChildren(
    ...settings.blocked_apps.map((name) => {
      const li = h("li");
      const remove = h(
        "button",
        { type: "button", class: "btn btn-small", "aria-label": t("safety.blocked.removeLabel", { name }) },
        t("safety.blocked.remove"),
      );
      remove.addEventListener("click", () => {
        change((s) => (s.blocked_apps = s.blocked_apps.filter((x) => x !== name)));
        renderBlocked();
        $("blocked-input").focus();
      });
      li.append(h("div", { class: "row-main" }, name), remove);
      return li;
    }),
  );
  $("blocked-empty").hidden = settings.blocked_apps.length > 0;
}

function wireSafety(): void {
  for (const radio of document.querySelectorAll<HTMLInputElement>('input[name="confirm-mode"]')) {
    radio.addEventListener("change", () => {
      if (radio.checked) change((s) => (s.confirm_mode = radio.value as ConfirmMode));
    });
  }
  const micSelect = $<HTMLSelectElement>("voice-microphone");
  micSelect.addEventListener("change", () => change((s) => (s.voice_microphone = micSelect.value)));
  // Devices come and go: look again each time the list is about to be used.
  micSelect.addEventListener("pointerdown", () => void renderMicrophones());
  micSelect.addEventListener("focus", () => void renderMicrophones());
  const namesBox = $<HTMLTextAreaElement>("voice-names");
  namesBox.addEventListener("input", () => change((s) => (s.voice_names = namesBox.value)));
  const handsFreeBox = $<HTMLInputElement>("voice-hands-free");
  handsFreeBox.addEventListener("change", () => change((s) => (s.voice_hands_free = handsFreeBox.checked)));
  for (const radio of document.querySelectorAll<HTMLInputElement>('input[name="pointer-mode"]')) {
    radio.addEventListener("change", () => {
      if (!radio.checked) return;
      change((s) => (s.pointer_mode = radio.value as PointerMode));
      renderStopHelp();
    });
  }
  const input = $<HTMLInputElement>("blocked-input");
  $("blocked-form").addEventListener("submit", (e) => {
    e.preventDefault();
    const name = input.value.trim();
    if (!name || !settings) return;
    input.value = "";
    if (settings.blocked_apps.some((x) => x.toLowerCase() === name.toLowerCase())) return;
    change((s) => s.blocked_apps.push(name));
    renderBlocked();
  });
}

/** How to stop depends on the pointer mode: in ghost mode moving the mouse alone does not pause. */
function renderStopHelp(): void {
  const ghost = (settings?.pointer_mode ?? "ghost") === "ghost";
  $("stop-touch").textContent = t(ghost ? "safety.stop.touch.ghost" : "safety.stop.touch.real");
}

// ------------------------------------------------------------- microphone

let micListing = false;

/** Fill the microphone list: the system's default first, then each device. */
async function renderMicrophones(): Promise<void> {
  if (micListing || !settings) return;
  micListing = true;
  try {
    const select = $<HTMLSelectElement>("voice-microphone");
    const mics = await api.voiceMicrophones().catch(() => []);
    const chosen = settings.voice_microphone ?? "";
    const systemDefault = mics.find((m) => m.default)?.name;
    const options = [
      new Option(systemDefault ? t("voice.microphone.system", { name: systemDefault }) : t("voice.microphone.systemNone"), ""),
      ...mics.map((m) => new Option(m.name, m.name)),
    ];
    // A chosen microphone that is unplugged stays in the list, marked.
    if (chosen && !mics.some((m) => m.name === chosen)) {
      options.push(new Option(t("voice.microphone.missing", { name: chosen }), chosen));
    }
    select.replaceChildren(...options);
    select.value = chosen;
  } finally {
    micListing = false;
  }
}

// -------------------------------------------------------------- shortcuts

const MODIFIERS = ["cmd", "ctrl", "alt", "shift"];

/** True for "cmd+shift+g" or "f5": known modifiers in front, one real key last. */
function validKeys(keys: string): boolean {
  const parts = keys.split("+");
  const key = parts[parts.length - 1];
  return Boolean(key) && !MODIFIERS.includes(key) && parts.slice(0, -1).every((m) => MODIFIERS.includes(m));
}

function setShortcutError(next: typeof shortcutError): void {
  shortcutError = next;
  $("shortcut-error").textContent = next ? t(next.id, next.params) : "";
}

function renderShortcuts(): void {
  if (!settings) return;
  const list = settings.custom_shortcuts;
  $("shortcut-rows").replaceChildren(
    ...list.map((sc) => {
      const tr = h("tr");
      const remove = h(
        "button",
        { type: "button", class: "btn btn-small", "aria-label": t("shortcuts.removeLabel", { keys: sc.keys, action: sc.action }) },
        t("shortcuts.remove"),
      );
      remove.addEventListener("click", () => {
        change((s) => (s.custom_shortcuts = s.custom_shortcuts.filter((x) => x !== sc)));
        setShortcutError(null);
        renderShortcuts();
        $("shortcut-app").focus();
      });
      const keys = h("td");
      keys.append(h("code", {}, sc.keys));
      const last = h("td");
      last.append(remove);
      tr.append(h("td", sc.app ? {} : { class: "muted" }, sc.app || t("shortcuts.everyApp")), keys, h("td", {}, sc.action), last);
      return tr;
    }),
  );
  $("shortcut-table").hidden = list.length === 0;
  $("shortcut-empty").hidden = list.length > 0;
}

/** The sites and apps OnTheFly has learned the purpose of, under the shortcuts. */
async function renderPlaces(): Promise<void> {
  let list: LearnedPlace[] = [];
  try {
    list = await api.learnedPlaces();
  } catch {
    // The list is a convenience: without it the section just shows as empty.
  }
  $("places-rows").replaceChildren(
    ...list.map((place) => {
      const tr = h("tr");
      tr.append(h("td", {}, place.name), h("td", { class: "muted" }, place.kind));
      return tr;
    }),
  );
  $("places-table").hidden = list.length === 0;
  $("places-empty").hidden = list.length > 0;
  $("places-clear").hidden = list.length === 0;
}

function wirePlaces(): void {
  $("places-clear").addEventListener("click", () => {
    void api.forgetPlaces().then(renderPlaces);
  });
  // Notes are taken while the settings window is in the background.
  window.addEventListener("focus", () => void renderPlaces());
  void renderPlaces();
}

function wireShortcuts(): void {
  const app = $<HTMLInputElement>("shortcut-app");
  const action = $<HTMLInputElement>("shortcut-action");
  // Same capture control as the global hotkeys, but in the engine's
  // lower-case form ("cmd+shift+g").
  shortcutKeys = hotkeyField(
    $("shortcut-keys"),
    (v) => {
      pendingShortcutKeys = v;
      setShortcutError(null);
    },
    "engine",
  );
  $("shortcut-form").addEventListener("submit", (e) => {
    e.preventDefault();
    if (!settings) return;
    const entry: CustomShortcut = {
      app: app.value.trim().slice(0, MAX_SHORTCUT_APP),
      keys: pendingShortcutKeys,
      action: action.value.trim().slice(0, MAX_SHORTCUT_ACTION),
    };
    if (settings.custom_shortcuts.length >= MAX_SHORTCUTS) {
      setShortcutError({ id: "shortcuts.error.full", params: { max: MAX_SHORTCUTS } });
      return;
    }
    if (!validKeys(entry.keys)) {
      setShortcutError({ id: "shortcuts.error.keys" });
      $("shortcut-keys").querySelector("button")?.focus();
      return;
    }
    if (!entry.action) {
      setShortcutError({ id: "shortcuts.error.action" });
      action.focus();
      return;
    }
    const same = (x: CustomShortcut) => x.keys === entry.keys && x.app.toLowerCase() === entry.app.toLowerCase();
    if (settings.custom_shortcuts.some(same)) {
      setShortcutError({ id: "shortcuts.error.duplicate" });
      return;
    }
    change((s) => s.custom_shortcuts.push(entry));
    setShortcutError(null);
    pendingShortcutKeys = "";
    shortcutKeys.set("");
    action.value = "";
    renderShortcuts();
    app.focus(); // the app name stays, ready for the next shortcut in the same app
  });
}

// ------------------------------------------------------------ permissions

function renderPermissions(): void {
  if (!perms) return;
  const current = perms;
  const kinds: PermissionKind[] =
    info?.platform === "macos" ? ["screen_recording", "accessibility", "microphone"] : ["microphone"];
  const errorEl = $("perm-error");
  const active = document.activeElement as HTMLElement | null;
  const focusedKind = active?.closest<HTMLElement>("#perm-list li")?.dataset.kind;
  $("perm-list").replaceChildren(
    ...kinds.map((kind) => {
      const name = t(`perm.${kind}` as StringId);
      const granted = current[kind];
      const li = h("li", { "data-kind": kind });
      const main = h("div", { class: "row-main" });
      main.append(
        h("div", { class: "row-title" }, name),
        h("div", { class: "row-meta" }, t(`perm.${kind}.note` as StringId)),
      );
      const open = h(
        "button",
        { type: "button", class: granted ? "btn btn-small" : "btn btn-small btn-primary", "aria-label": t("perm.openLabel", { name }) },
        t("perm.open"),
      );
      open.addEventListener("click", () => {
        api.openPermissionSettings(kind).catch((e) => {
          errorEl.textContent = t("perm.failed", { message: errorText(e) });
          errorEl.hidden = false;
        });
      });
      const side = h("div", { class: "row-side" });
      side.append(
        h("span", { class: "row-state", "data-tone": granted ? "ok" : "warn" }, t(granted ? "perm.granted" : "perm.missing")),
        open,
      );
      li.append(main, side);
      return li;
    }),
  );
  if (focusedKind) {
    document.querySelector<HTMLElement>(`#perm-list li[data-kind="${focusedKind}"] button`)?.focus();
  }
}

async function refreshPermissions(): Promise<void> {
  const errorEl = $("perm-error");
  try {
    perms = await api.getPermissions();
    errorEl.hidden = true;
    renderPermissions();
  } catch (e) {
    errorEl.textContent = t("perm.failed", { message: errorText(e) });
    errorEl.hidden = false;
  }
}

// --------------------------------------------------------------- language

function wireUiLanguage(): void {
  const select = $<HTMLSelectElement>("ui-language");
  select.append(h("option", { value: "auto" }, t("settings.language.auto")));
  for (const [code, name] of UI_LANGUAGES) select.append(h("option", { value: code }, name));
  select.addEventListener("change", () => {
    const value = select.value;
    change((s) => (s.ui_language = value));
    flushSave(); // no delay: the shell answers with settings://changed and every window switches
    // An explicit choice needs no help from the shell, so switch at once.
    if (isLang(value)) applyLanguage(value);
  });
}

/** Re-render all text in place; form values and focus are untouched. */
function applyLanguage(lang: Lang): void {
  if (lang === getLang()) return;
  setLang(lang);
  applyStrings();
  $<HTMLSelectElement>("ui-language").options[0].textContent = t("settings.language.auto");
  $<HTMLSelectElement>("voice-language").options[0].textContent = t("voice.language.auto");
  $("cc-copy-state").textContent = "";
  setSaveState(saveState);
  renderConnection();
  renderKeyState();
  renderModels();
  renderBlocked();
  renderStopHelp();
  renderShortcuts();
  setShortcutError(shortcutError);
  renderPermissions();
  shortcutKeys.refresh();
  talkHotkey.refresh();
  barHotkey.refresh();
}

// ------------------------------------------------------------------- main

function fillForm(s: Settings): void {
  for (const r of document.querySelectorAll<HTMLInputElement>('input[name="provider"]')) {
    r.checked = r.value === s.provider;
  }
  for (const r of document.querySelectorAll<HTMLInputElement>('input[name="confirm-mode"]')) {
    r.checked = r.value === s.confirm_mode;
  }
  for (const r of document.querySelectorAll<HTMLInputElement>('input[name="pointer-mode"]')) {
    r.checked = r.value === s.pointer_mode;
  }
  $<HTMLInputElement>("voice-hands-free").checked = s.voice_hands_free === true;
  // Not while it is being typed in: a save echoing back must not move the caret.
  const namesBox = $<HTMLTextAreaElement>("voice-names");
  if (document.activeElement !== namesBox) namesBox.value = s.voice_names ?? "";
  void renderMicrophones();
  // Tolerate settings saved by an older version.
  if (!Array.isArray(s.custom_shortcuts)) s.custom_shortcuts = [];
  $<HTMLInputElement>("api-model").value = s.anthropic_model;
  $<HTMLInputElement>("cc-model").value = s.claude_code_model ?? "";
  $<HTMLInputElement>("openai-url").value = s.openai_base_url;
  $<HTMLInputElement>("openai-model").value = s.openai_model;

  setLanguageSelect(s.voice_language);

  const ui = $<HTMLSelectElement>("ui-language");
  ui.value = isLang(s.ui_language) ? s.ui_language : "auto";

  talkHotkey.set(s.talk_hotkey);
  barHotkey.set(s.bar_hotkey);
  renderProviderPanels();
  renderBlocked();
  renderStopHelp();
  renderShortcuts();
}

async function main(): Promise<void> {
  await ensureBackend("settings");
  // Language first, so the window never shows the wrong one. The shell has
  // already resolved "auto" to a real language.
  let loadError: unknown = null;
  try {
    info = await api.appInfo();
    setLang(info.lang);
  } catch (e) {
    loadError = e;
  }
  applyStrings();

  showSection(location.hash.slice(1));
  window.addEventListener("hashchange", () => showSection(location.hash.slice(1)));

  wireConnection();
  wireVoice();
  wireSafety();
  wireShortcuts();
  wirePlaces();
  wireUiLanguage();
  barHotkey = hotkeyField($("bar-hotkey"), (v) => change((s) => (s.bar_hotkey = v)));

  $("about-repo").textContent = REPO_URL;
  $("about-open-repo").addEventListener("click", () => void openUrl(REPO_URL).catch(() => undefined));
  $("quit").addEventListener("click", () => void api.quit());

  await Promise.all([
    events.onDownloadProgress(onDownloadProgress),
    // Only the language is taken from this event: this window is the one
    // editing the settings, and may already hold a newer unsaved change.
    events.onSettingsChanged(({ lang, settings: saved }) => {
      // The shell owns the voice fields (a language may have been chosen in the bar).
      const before = settings?.voice_model;
      adoptVoiceFields(saved);
      if (settings && settings.voice_model !== before) renderModels();
      applyLanguage(lang);
    }),
    events.onVoiceSetup(onVoiceSetup),
    eventAdditions.onSettingsNavigate((section) => {
      if (location.hash.slice(1) === section) showSection(section);
      else location.hash = section;
    }),
  ]);

  try {
    if (loadError) throw loadError;
    settings = await api.getSettings();
  } catch (e) {
    const el = $("load-error");
    el.textContent = t("settings.loadFailed", { message: errorText(e) });
    el.hidden = false;
    return;
  }
  if (!info) return;
  fillForm(settings);
  $("about-version").textContent = info.version;

  api.hasApiKey().then(
    (has) => {
      hasKey = has;
      renderKeyState();
    },
    () => renderKeyState(),
  );
  api.hasOpenAiKey().then(
    (has) => {
      hasOpenAiKey = has;
      renderKeyState();
    },
    () => renderKeyState(),
  );
  void refreshConnection();
  void refreshPermissions();
  // A language-driven download may already be running when this window opens.
  const running = await api.voiceSetupStatus().catch(() => null);
  if (running) {
    autoSetupId = running.id;
    downloading.set(running.id, { received: running.received, total: running.total });
  }
  void loadModels().then(refreshRec);

  // The person usually comes back here after changing something in system
  // settings or installing Claude Code: check again then, never on a timer.
  window.addEventListener("focus", () => {
    void refreshPermissions();
    void refreshConnection();
  });
  // Do not lose a change made just before the window closes.
  window.addEventListener("pagehide", flushSave);
}

void main();
