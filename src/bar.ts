// The floating command bar (window label "bar").
//
// Kept deliberately light: no framework, no timers or animation while idle,
// the log is only rendered while it is open and is capped at MAX_LOG entries.
// Every dynamic string is written with textContent; model output, window
// titles and transcripts are untrusted.

import { getCurrentWindow, LogicalSize } from "@tauri-apps/api/window";
import {
  api,
  apiAdditions,
  events,
  type ConfirmRequest,
  type SessionEvent,
  type SessionState,
  type SettingsSection,
  type VoiceSetup,
} from "./api";
import { $, ensureBackend, errorText, h } from "./dom";
import { applyStrings, formatNumber, getLang, setLang, t, UI_LANGUAGES, type Lang, type StringId } from "./strings";

const BAR_WIDTH = 720; // logical px; matches tauri.conf.json
const MAX_WINDOW_HEIGHT = 760;
const MAX_LOG = 200;
const MAX_RUN_TEXT = 4000;
/** Ignore Allow for this long after a card appears, so a click or key press
 *  already on its way cannot approve something the person has not read. */
const ALLOW_ARM_MS = 600;
/** A press on the mic shorter than this is a click (toggle); longer is hold-to-talk. */
const HOLD_MS = 350;
const HINT_RECHECK_MS = 10 * 60 * 1000;

type Voice = "off" | "listening" | "transcribing";
/** `text` is a function so the line can be re-rendered when the language changes. */
type Outcome = { kind: "finished" | "error" | "note"; text: () => string };

// ------------------------------------------------------------------ state

let session: SessionState = "idle";
let starting = false; // prompt sent, run_started not seen yet
let voice: Voice = "off";
let micOwned = false; // this window started the recording (not the talk hotkey)
let micStart: Promise<void> | null = null;
let livePreview = false; // the text field is showing words still being spoken
let micRun = 0; // counts recordings, so a late answer about an old one is ignored
let handsFreeSetting = true; // Settings: keep listening and act at each pause
let handsFree = false; // a hands-free session is on: listen again after each run
let guard = false; // listening continuously: the microphone is open, before, during and after a request
let pendingRequest: string | null = null; // spoken during a run: starts once that run has stopped
let guardRun = 0; // counts those watches, so an old one notices it has been replaced
let guardTask: Promise<void> = Promise.resolve();
let lastAction = "";
let runText = "";
let outcome: Outcome | null = null;
const confirmQueue: ConfirmRequest[] = [];
let confirmShownAt = 0;

let logOpen = false;
let logLoading = false;
let logBacklog: SessionEvent[] = [];
let pendingAction: { summary: string; item: HTMLElement } | null = null;
let streaming: { runId: string; item: HTMLElement; node: Text } | null = null;

let platform: "macos" | "windows" | "linux" | null = null;
let hintsBusy = false;
let hintsCheckedAt = 0;
let hintsShown = 0;
let hintsAgain = false;

// Voice setup: the first-launch language question, the download that choosing
// a language starts, and the one-off line after it.
/** Settings.voice_setup_done: false means the question has not been answered or skipped yet. */
let setupDone: boolean | null = null;
type Rec = { id: string; size_mb: number; downloaded: boolean };
/** What each choice would download, from the shell (never worked out here). */
let recs: Record<string, Rec | null> = {};
let recsLoaded = false;
let choosing = false;
let setup: VoiceSetup | null = null;
let setupNotice: { kind: "done" } | { kind: "failed"; message: string } | null = null;
let setupPercent = -1;
let talkHotkey = "";
let voiceReady: boolean | null = null; // a voice model is downloaded (null: not known yet)
let modelSizes: Record<string, number> = {};

// --------------------------------------------------------------- elements

let root: HTMLElement;
let bar: HTMLElement;
let promptInput: HTMLInputElement;
let micBtn: HTMLButtonElement;
let stopBtn: HTMLButtonElement;
let resumeBtn: HTMLButtonElement;
let statusEl: HTMLElement;
let logEl: HTMLElement;
let logList: HTMLElement;
let logEmpty: HTMLElement;
let logToggle: HTMLButtonElement;
let hintsEl: HTMLElement;
let card: HTMLElement;
let denyBtn: HTMLButtonElement;

// ----------------------------------------------------------------- status

/** The providers report a stopped run in English; show it in the interface language. */
function runMessage(message: string): string {
  return message.trim() === "Cancelled." ? t("log.cancelled") : message;
}

function busy(): boolean {
  return starting || session === "running" || session === "paused";
}

function render(): void {
  let state: string;
  let text: string;

  if (voice === "listening" || (guard && !busy() && confirmQueue.length === 0)) {
    state = "listening";
    text = t("status.listening");
  } else if (voice === "transcribing") {
    state = "transcribing";
    text = t("status.transcribing");
  } else if (confirmQueue.length > 0) {
    state = "working";
    text = t("status.waitingConfirm");

  } else if (session === "paused") {
    state = "paused";
    text = t("status.paused");
  } else if (session === "stopped") {
    state = "stopped";
    text = t("status.stoppedResume");
  } else if (starting) {
    state = "working";
    text = t("status.starting");
  } else if (session === "running") {
    state = "working";
    text = lastAction ? t("status.workingOn", { action: lastAction }) : t("status.working");
  } else if (outcome) {
    state = outcome.kind === "note" ? "idle" : outcome.kind;
    text = outcome.text();
  } else {
    state = "idle";
    text = t("status.idle");
  }

  root.dataset.state = state;
  if (statusEl.textContent !== text) statusEl.textContent = text;

  const resumable = voice === "off" && (session === "paused" || session === "stopped");
  // One button: the microphone. While a request is carried out it is the
  // stop button, whether or not it is also listening.
  const working = busy();
  stopBtn.hidden = true;
  resumeBtn.hidden = !resumable;

  // While a spoken request is carried out the microphone stays open, to
  // hear "stop": show it as on, and let a press on it close it.
  const recording = (voice === "listening" && micOwned) || guard;
  micBtn.disabled = confirmQueue.length > 0 || (!working && voice !== "off" && !recording);
  micBtn.dataset.mode = working ? "stop" : "mic";
  micBtn.setAttribute("aria-pressed", String(recording));
  const micLabel = t(working ? "bar.stop.label" : recording ? "bar.mic.stop" : "bar.mic.start");
  micBtn.setAttribute("aria-label", micLabel);
  micBtn.title = micLabel;
  // The menu bar on macOS, the tray elsewhere.
  const hideLabel = t(platform === "macos" || platform === null ? "bar.hide" : "bar.hide.tray");
  const hideBtn = $("hide");
  hideBtn.setAttribute("aria-label", hideLabel);
  hideBtn.title = hideLabel;
}

function fail(id: "status.error" | "status.failed", e: unknown): void {
  const message = errorText(e);
  outcome = { kind: "error", text: () => t(id, { message }) };
}

// ---------------------------------------------------------- session events

function onSessionEvent(e: SessionEvent): void {
  // Pointer positions are for the overlay window; there can be many, so do
  // no work at all for them here.
  if (e.kind === "pointer") return;
  switch (e.kind) {
    case "run_started":
      starting = false;
      session = "running";
      outcome = null;
      lastAction = "";
      runText = "";
      // Said while this request was still starting: it gives way now.
      if (pendingRequest) void api.stopSession().catch(() => undefined);
      break;
    case "assistant_text":
      runText = (runText + e.text).slice(-MAX_RUN_TEXT);
      break;
    case "action_started":
      lastAction = e.summary;
      break;
    case "status_changed":
      session = e.status.state;
      if (session === "running") outcome = null;
      break;
    case "run_finished":
      starting = false;
      if (session === "running") session = "idle"; // corrected by status_changed if the shell disagrees
      if (e.ok) {
        const final = e.message.trim() || runText.trim();
        outcome = { kind: "finished", text: () => final || t("status.finished") };
      } else {
        const message = e.message;
        outcome = { kind: "error", text: () => t("status.failed", { message: runMessage(message) }) };
      }
      // Listening continuously: the microphone stays open as it is. After
      // this event is fully handled, and the bar idle, what was said
      // during the run starts as the next request.
      void Promise.resolve().then(() => {
        const next = pendingRequest;
        pendingRequest = null;
        if (next) {
          promptInput.value = next;
          void submit();
        } else if (handsFree) guardBegin(); // only if the loop had ended
      });
      break;
    case "error":
      starting = false;
      clearPreview();
      if (voice === "transcribing") voice = "off";
      fail("status.error", e.message);
      break;
    case "observed":
    case "action_finished":
      break;
    default:
      return; // a kind this version does not know: ignore it, never throw
  }
  if (logOpen) appendLog(e);
  else if (logLoading) logBacklog.push(e);
  render();
}

// -------------------------------------------------------------------- log

function logItem(kind: string, mark: string, body: string, markLabel?: string): HTMLElement {
  const item = h("li", { class: "log-item", "data-kind": kind });
  item.append(h("span", { class: "log-mark", "aria-hidden": "true" }, mark));
  const bodyEl = h("div", { class: "log-body" });
  if (markLabel) bodyEl.append(h("span", { class: "visually-hidden" }, `${markLabel}: `));
  bodyEl.append(document.createTextNode(body));
  item.append(bodyEl);
  return item;
}

function setResult(item: HTMLElement, ok: boolean, message: string): void {
  item.dataset.result = ok ? "ok" : "failed";
  const mark = item.querySelector(".log-mark");
  if (mark) mark.textContent = ok ? "✓" : "✕";
  const label = item.querySelector(".log-body .visually-hidden");
  if (label) label.textContent = `${t(ok ? "log.mark.ok" : "log.mark.failed")}: `;
  if (message && !ok) item.append(h("div", { class: "log-sub" }, message));
}

function appendLog(e: SessionEvent): void {
  let item: HTMLElement | null = null;

  switch (e.kind) {
    case "run_started":
      item = logItem("prompt", "›", e.prompt, t("log.you"));
      break;
    case "assistant_text": {
      const s = streaming;
      if (s && s.runId === e.run_id && s.item.isConnected && s.item === logList.lastElementChild) {
        const stick = nearBottom();
        s.node.appendData(e.text);
        if (stick) scrollLogToEnd();
        return;
      }
      item = logItem("text", "", "", t("log.assistant"));
      const node = document.createTextNode(e.text);
      item.querySelector(".log-body")?.append(node);
      streaming = { runId: e.run_id, item, node };
      break;
    }
    case "observed": {
      const text = !e.app
        ? t("log.observedScreen")
        : e.window_title
          ? t("log.observedWindow", { app: e.app, title: e.window_title })
          : t("log.observed", { app: e.app });
      item = logItem("observed", "·", text);
      break;
    }
    case "action_started":
      item = logItem("action", "…", e.summary, t("log.mark.pending"));
      item.dataset.result = "pending";
      // The intent is the model's own claim: labelled as such, plain text only.
      if (e.intent) item.append(h("div", { class: "log-sub" }, t("log.intent", { intent: e.intent })));
      pendingAction = { summary: e.summary, item };
      break;
    case "action_finished": {
      const p = pendingAction;
      pendingAction = null;
      if (p && p.summary === e.summary && p.item.isConnected) {
        setResult(p.item, e.ok, e.message);
        return;
      }
      item = logItem("action", "", e.summary, "");
      item.querySelector(".log-body")?.prepend(h("span", { class: "visually-hidden" }));
      setResult(item, e.ok, e.message);
      break;
    }
    case "status_changed":
      if (e.status.state === "paused") item = logItem("state", "‖", t("log.state.paused"));
      else if (e.status.state === "stopped") item = logItem("state", "■", t("log.state.stopped"));
      else return;
      break;
    case "run_finished":
      if (e.ok) {
        const text =
          e.cost_usd != null ? t("log.finishedCost", { cost: formatNumber(e.cost_usd, 2) }) : t("log.finished");
        item = logItem("state", "✓", text);
      } else {
        item = logItem("error", "✕", runMessage(e.message), t("log.failed"));
      }
      break;
    case "error":
      item = logItem("error", "!", e.message, t("log.error"));
      break;
    default:
      return; // "pointer" and any kind added later have no log entry
  }

  if (!item) return;
  const stick = nearBottom();
  logList.append(item);
  while (logList.childElementCount > MAX_LOG) logList.firstElementChild?.remove();
  logEmpty.hidden = true;
  if (stick) scrollLogToEnd();
}

function nearBottom(): boolean {
  return logEl.scrollHeight - logEl.scrollTop - logEl.clientHeight < 40;
}

function scrollLogToEnd(): void {
  logEl.scrollTop = logEl.scrollHeight;
}

function clearLog(): void {
  logList.replaceChildren();
  pendingAction = null;
  streaming = null;
}

function syncLogToggle(open: boolean): void {
  logToggle.setAttribute("aria-expanded", String(open));
  $("log-toggle-text").textContent = t(open ? "bar.log.hide" : "bar.log.show");
}

async function openLog(): Promise<void> {
  if (logOpen || logLoading) return;
  logLoading = true;
  logBacklog = [];
  logEl.hidden = false;
  syncLogToggle(true);
  clearLog();
  logEmpty.hidden = false;
  let history: SessionEvent[] = [];
  try {
    history = await api.getActionLog();
  } catch (e) {
    history = [{ kind: "error", message: errorText(e) }];
  }
  if (!logLoading) return; // closed again while loading
  logLoading = false;
  logOpen = true;
  // More events than entries is normal (streamed text merges), so replay a
  // generous tail and let the cap trim it.
  const shown = history.filter((e) => e && e.kind !== "pointer");
  for (const e of shown.slice(-MAX_LOG * 4)) appendLog(e);
  for (const e of logBacklog) appendLog(e);
  logBacklog = [];
  scrollLogToEnd();
}

function closeLog(): void {
  logOpen = false;
  logLoading = false;
  logBacklog = [];
  logEl.hidden = true;
  syncLogToggle(false);
  clearLog(); // nothing kept in the DOM while closed
}

// ------------------------------------------------------------ prompt/voice

async function submit(): Promise<void> {
  const text = promptInput.value.trim();
  if (!text) return;
  if (busy()) {
    statusEl.textContent = t("status.busy"); // replaced by the next real update
    return;
  }
  starting = true;
  outcome = null;
  lastAction = "";
  render();
  try {
    await api.submitPrompt(text);
    promptInput.value = "";
  } catch (e) {
    starting = false;
    fail("status.error", e);
    render();
    void refreshHints(true);
  }
}

/** Remove words shown while they were being spoken. */
function clearPreview(): void {
  if (!livePreview) return;
  livePreview = false;
  promptInput.value = "";
  promptInput.classList.remove("previewing");
}

function handleTranscript(text: string): void {
  const clean = text.trim();
  clearPreview(); // replaced by the final text, or by nothing
  if (!clean) {
    outcome = { kind: "note", text: () => t("status.noSpeech") };
    render();
    // A noise, not words. In a hands-free session keep listening.
    if (handsFree) micBegin();
    return;
  }
  promptInput.value = clean;
  void submit();
}

function micBegin(): void {
  if (voice !== "off" || guard || busy() || confirmQueue.length > 0) return;
  if (!micReady()) return;
  voice = "listening";
  micOwned = true;
  outcome = null;
  render();
  const run = ++micRun;
  probeAnimation(run);
  micStart = api
    .voiceStart()
    .then(() => void endWhenQuiet(run))
    .catch((e) => {
      voice = "off";
      micOwned = false;
      handsFree = false;
      fail("status.error", e);
      render();
      void refreshHints(true);
    });
}

/**
 * Diagnostic: is the listening animation really running in this window? One
 * line in the log per recording, a second after it starts. Labels and counts
 * only.
 */
function probeAnimation(run: number): void {
  let frames = 0;
  const began = performance.now();
  const tick = () => {
    frames += 1;
    if (performance.now() - began < 1000) requestAnimationFrame(tick);
  };
  requestAnimationFrame(tick);
  setTimeout(() => {
    if (run !== micRun) return;
    const anims = micBtn.getAnimations({ subtree: true });
    const states = anims.map((a) => a.playState).join("-") || "none";
    const reduced = matchMedia("(prefers-reduced-motion: reduce)").matches;
    void api.trace(
      `anim: pressed ${micBtn.getAttribute("aria-pressed")} frames ${frames} animations ${anims.length} ${states} reduced ${reduced} visible ${document.visibilityState} focus ${document.hasFocus()}`,
    );
  }, 1200);
}

/** Nobody has to press anything to finish: a pause after speaking ends it. */
async function endWhenQuiet(run: number): Promise<void> {
  let dead: unknown = null;
  const why = await api.voiceUntilSilence().catch((e) => {
    dead = e;
    return "gone" as const;
  });
  if (run !== micRun || !micOwned || voice !== "listening") return; // ended some other way meanwhile
  if (dead !== null) {
    // The microphone delivers no sound at all; the shell has closed it.
    voice = "off";
    micOwned = false;
    handsFree = false;
    clearPreview();
    fail("status.error", dead);
    render();
    return;
  }
  if (why === "ended") {
    void api.trace("stop: pause after speech");
    void micEnd();
  } else if (why === "silent") {
    handsFree = false; // nobody is talking: close the microphone and stay closed
    micCancel();
    outcome = { kind: "note", text: () => t("status.noSpeech") };
    render();
  }
}

async function micEnd(): Promise<void> {
  if (!micOwned || voice !== "listening") return;
  await micStart;
  if (!micOwned || voice !== "listening") return; // start failed or was cancelled
  voice = "transcribing";
  render();
  try {
    const text = await api.voiceStop();
    voice = "off";
    micOwned = false;
    handleTranscript(text);
  } catch (e) {
    voice = "off";
    micOwned = false;
    clearPreview();
    fail("status.error", e);
    render();
  }
}

/**
 * Words that mean "stop", as Whisper writes them in the three languages
 * (including "stop" heard through Vietnamese spelling).
 */
const STOP_WORDS = ["stop", "cancel", "halt", "dừng", "ngừng", "thôi", "hủy", "huỷ", "stốp", "xtốp", "tốp"];
const STOP_WORDS_JA = ["止めて", "とめて", "やめて", "止まって", "とまって", "ストップ", "中止", "停止"];

/**
 * Is this short remark an order to stop? Only a remark of a few words
 * counts, so talk in the room that happens to contain "stop" does not end a
 * run. (Stopping by mistake is cheap; the user can resume.)
 */
function isStopOrder(text: string): boolean {
  const clean = text.toLowerCase().normalize("NFC").replace(/[.,!?;:。、！？「」"'’()]/g, " ").trim();
  if (!clean) return false;
  if (clean.length <= 12 && STOP_WORDS_JA.some((w) => clean.includes(w))) return true;
  const words = clean.split(/\s+/);
  return words.length <= 4 && words.some((w) => STOP_WORDS.includes(w));
}

/** May the microphone be opened now? If not, says why in the status line. */
function micReady(): boolean {
  if (setup && voiceReady !== true) {
    // Not an error: the model is simply still on its way.
    outcome = { kind: "note", text: () => t("status.voiceSettingUp") };
    render();
    return false;
  }
  if (setupDone === false && voiceReady !== true && !$("ask").hidden) {
    // Nothing chosen yet: point at the question instead of failing.
    outcome = { kind: "note", text: () => t("status.chooseLanguageFirst") };
    render();
    $("ask-choices").querySelector<HTMLElement>("button")?.focus();
    return false;
  }
  return true;
}

/** Start listening: continuously if that is the setting, else for one request. */
function listenBegin(): void {
  if (voice !== "off" || guard) return;
  handsFree = handsFreeSetting;
  if (!handsFree) micBegin();
  else if (micReady()) {
    outcome = null;
    guardBegin();
  }
}

/**
 * Listening continuously: one loop, with the microphone open the whole time,
 * before, during and after a request. Each sentence is a request. Said while
 * another is being carried out, it replaces that one (and an order to stop
 * just stops it). The microphone is opened again before the words are
 * recognised and is not closed when a request ends, so nothing said in
 * between is lost.
 */
function guardBegin(): void {
  if (guard || !handsFree || voice !== "off") return;
  guard = true;
  const run = ++guardRun;
  render();
  const mine = () => guard && run === guardRun;
  guardTask = (async () => {
    while (mine()) {
      try {
        await api.voiceStart(); // nothing to do when it is already open
      } catch (e) {
        if (!mine()) return;
        handsFree = false;
        // During a request the Stop button and Escape still work.
        if (!busy()) {
          fail("status.error", e);
          void refreshHints(true);
        }
        break;
      }
      if (!mine()) return; // guardEnd closes the recording
      let dead: unknown = null;
      const why = await api.voiceUntilSilence().catch((e) => {
        dead = e;
        return "gone" as const;
      });
      if (!mine()) return;
      if (dead !== null) {
        // The microphone delivers no sound at all; the shell has closed it.
        handsFree = false;
        clearPreview();
        fail("status.error", dead);
        break;
      }
      if (why === "ended") {
        const text = (await api.voiceStop(true).catch(() => "")).trim();
        if (!mine()) return;
        clearPreview();
        const working = busy();
        const order = isStopOrder(text);
        void api.trace(`listen: heard ${text.length} characters, request in progress ${working}, stop order ${order}`);
        if (!text || confirmQueue.length > 0) continue; // a noise, or a question is waiting for a click
        if (working) {
          if (order) {
            void api.trace("stop: spoken order during a run");
          } else {
            // The next request, every time: it replaces the one in progress
            // and starts as soon as that one has stopped.
            void api.trace("listen: a new spoken request replaces the run");
            pendingRequest = text;
            promptInput.value = text;
          }
          await api.stopSession().catch(() => undefined);
        } else if (!order) {
          promptInput.value = text;
          void submit();
        }
      } else if (why === "silent") {
        await api.voiceCancel().catch(() => undefined); // start again with an empty recording
      } else {
        // The recording was closed some other way; open it again, unless
        // that keeps happening.
        await new Promise((done) => setTimeout(done, 300));
      }
    }
    if (run === guardRun) {
      guard = false;
      render();
      await api.voiceCancel().catch(() => undefined);
    }
  })();
}

/** Stop listening continuously and close the microphone. */
async function guardEnd(): Promise<void> {
  if (guard) {
    guard = false;
    guardRun += 1;
    clearPreview();
    render();
    await api.voiceCancel().catch(() => undefined);
  }
  await guardTask.catch(() => undefined);
}

function micCancel(): void {
  if (!micOwned || voice !== "listening") return;
  voice = "off";
  micOwned = false;
  clearPreview();
  render();
  void Promise.resolve(micStart)
    .then(() => api.voiceCancel())
    .catch(() => undefined);
}

/** Stop the request in progress and stop listening: one press ends everything. */
function stopEverything(how: string): void {
  void api.trace(`stop: ${how}, the request and listening end`);
  handsFree = false;
  pendingRequest = null;
  void guardEnd();
  micCancel();
  api.stopSession().catch((e) => {
    fail("status.error", e);
    render();
  });
}

function wireMic(): void {
  let pressedAt = 0;
  let stopOnRelease = false;

  micBtn.addEventListener("pointerdown", (e) => {
    if (e.button !== 0 || micBtn.disabled) return;
    try {
      micBtn.setPointerCapture(e.pointerId);
    } catch {
      /* not fatal */
    }
    if (busy()) {
      stopEverything("button pressed during a request");
    } else if (guard) {
      // Pressed while listening continuously: close the microphone.
      handsFree = false;
      void api.trace("stop: microphone button pressed, listening ends");
      void guardEnd();
    } else if (voice === "off") {
      // The event's own time: when the press happened, not when we heard of it.
      // Only a single request can be ended by letting go of a held button.
      pressedAt = handsFreeSetting ? 0 : e.timeStamp;
      listenBegin();
    } else if (micOwned && voice === "listening") {
      handsFree = false; // pressing the button while it listens ends the session
      stopOnRelease = true;
    }
  });

  const release = (e: PointerEvent) => {
    if (stopOnRelease) {
      stopOnRelease = false;
      void api.trace("stop: microphone button pressed while listening");
      void micEnd();
    } else if (pressedAt && e.timeStamp - pressedAt >= HOLD_MS) {
      void api.trace("stop: microphone button held then released");
      void micEnd(); // it was a hold: letting go ends it
    }
    pressedAt = 0;
  };
  micBtn.addEventListener("pointerup", release);
  micBtn.addEventListener("pointercancel", release);

  // Keyboard activation (Space/Enter) arrives as a click with detail 0.
  micBtn.addEventListener("click", (e) => {
    if (e.detail !== 0) return;
    if (busy()) stopEverything("button activated from the keyboard during a request");
    else if (guard) {
      handsFree = false;
      void guardEnd();
    } else if (voice === "off") listenBegin();
    else {
      void api.trace("stop: microphone button activated from the keyboard");
      handsFree = false;
      void micEnd();
    }
  });
}

// ----------------------------------------------------------- confirmation

function showConfirm(): void {
  const req = confirmQueue[0];
  if (!req) {
    card.hidden = true;
    bar.inert = false;
    render();
    if (document.hasFocus()) promptInput.focus();
    return;
  }
  $("confirm-summary").textContent = req.summary;
  $("confirm-reason").textContent = req.reason;
  $("confirm-intent-block").hidden = !req.intent;
  $("confirm-intent").textContent = req.intent ?? "";
  const more = $("confirm-more");
  more.hidden = confirmQueue.length < 2;
  more.textContent = t("confirm.more", { count: confirmQueue.length - 1 });
  card.dataset.id = req.id;
  card.hidden = false;
  bar.inert = true; // keyboard and pointer stay on the card
  confirmShownAt = performance.now();
  denyBtn.focus();
  render();
}

function answerConfirm(approved: boolean): void {
  const req = confirmQueue[0];
  if (!req || card.dataset.id !== req.id) return;
  if (approved && performance.now() - confirmShownAt < ALLOW_ARM_MS) return;
  confirmQueue.shift();
  api.confirmResponse(req.id, approved).catch((e) => {
    fail("status.error", e);
    render();
  });
  showConfirm();
}

function onConfirmRequest(req: ConfirmRequest): void {
  if (confirmQueue.some((r) => r.id === req.id)) return;
  confirmQueue.push(req);
  if (confirmQueue.length === 1) {
    showConfirm();
  } else {
    // Only the "more waiting" count changes; focus and the card stay put.
    const more = $("confirm-more");
    more.hidden = false;
    more.textContent = t("confirm.more", { count: confirmQueue.length - 1 });
  }
}

function onConfirmClosed(id: string): void {
  const i = confirmQueue.findIndex((r) => r.id === id);
  if (i < 0) return;
  confirmQueue.splice(i, 1);
  showConfirm();
}

// ------------------------------------------------------------------ hints

/** The × of a dismiss button: the same line icon as the one in index.html. */
function closeIcon(): SVGSVGElement {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("aria-hidden", "true");
  svg.setAttribute("class", "icon");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("width", "14");
  svg.setAttribute("height", "14");
  const path = document.createElementNS(ns, "path");
  path.setAttribute("d", "M6 6l12 12M18 6L6 18");
  svg.append(path);
  return svg;
}

interface Hint {
  id: string;
  text: StringId;
  /** Where a click on the tip leads. Without one the tip is plain text: a notice, not a shortcut. */
  section?: SettingsSection;
  optional: boolean;
}

function dismissed(id: string): boolean {
  try {
    return localStorage.getItem(`onthefly.hint.${id}`) === "hidden";
  } catch {
    return false;
  }
}

function dismiss(id: string): void {
  try {
    localStorage.setItem(`onthefly.hint.${id}`, "hidden");
  } catch {
    /* private mode or storage disabled: the tip simply comes back */
  }
}

function openSettings(section?: SettingsSection): void {
  const p = section ? apiAdditions.openSettingsAt(section) : api.openSettingsWindow();
  p.catch((e) => {
    fail("status.error", e);
    render();
  });
}

// ------------------------------------------------------------ voice setup

function sizeText(mb: number): string {
  return mb >= 1000
    ? t("voice.model.size.gb", { size: formatNumber(mb / 1000, 1) })
    : t("voice.model.size.mb", { size: formatNumber(mb) });
}

function setupSize(s: VoiceSetup): string {
  return sizeText(modelSizes[s.id] ?? Math.round(s.total / 1_000_000));
}

/** The question shows until a language is chosen or it is skipped, and never over a download or its result. */
function askVisible(): boolean {
  return setupDone === false && !setup && !setupNotice && !choosing;
}

/** The languages the question names, in their fixed order (the interface language is moved to the front). */
const ASK_LANGUAGES: Lang[] = ["en", "vi", "ja"];

/** Builds the choices: the interface language first, "several / another" last. */
function renderAsk(): void {
  const box = $("ask");
  const show = askVisible();
  const hadFocus = box.contains(document.activeElement);
  const focused = (document.activeElement as HTMLElement | null)?.dataset?.language;
  box.hidden = !show;
  if (!show) {
    if (hadFocus) promptInput.focus();
    return;
  }
  const names = new Map<string, string>(UI_LANGUAGES);
  const order = [getLang(), ...ASK_LANGUAGES.filter((c) => c !== getLang()), "auto"];
  $("ask-choices").replaceChildren(
    ...order.map((code) => {
      const name = code === "auto" ? t("ask.both") : (names.get(code) ?? code);
      const rec = recs[code];
      const btn = h("button", { type: "button", class: "btn btn-small", "data-language": code });
      // Each name is in its own language: say so, so it gets that language's glyphs and voice.
      btn.append(code === "auto" ? name : h("span", { lang: code }, name));
      if (rec) {
        const size = rec.downloaded ? t("ask.ready") : sizeText(rec.size_mb);
        btn.append(" ", h("span", { class: "ask-size" }, size));
        btn.setAttribute(
          "aria-label",
          rec.downloaded ? t("ask.choiceReadyLabel", { language: name }) : t("ask.choiceLabel", { language: name, size }),
        );
      }
      btn.addEventListener("click", () => void chooseLanguage(code));
      return btn;
    }),
  );
  if (focused) $("ask-choices").querySelector<HTMLElement>(`[data-language="${focused}"]`)?.focus();
}

async function loadRecs(): Promise<void> {
  const codes = [...ASK_LANGUAGES, "auto"];
  const got = await Promise.all(codes.map((c) => api.voiceRecommendation(c).catch(() => null)));
  recs = Object.fromEntries(codes.map((c, i) => [c, got[i]]));
  recsLoaded = true;
  renderAsk();
}

async function chooseLanguage(code: string): Promise<void> {
  if (choosing) return;
  const ready = recs[code]?.downloaded === true;
  choosing = true;
  renderAsk();
  try {
    // The shell saves the language, picks the model and downloads it if it
    // is missing; progress and the outcome arrive as events.
    await api.voiceChooseLanguage(code);
    setupDone = true;
    if (ready && !setup && !setupNotice) {
      voiceReady = true;
      setupNotice = { kind: "done" }; // nothing to download: it is ready now
    }
  } catch (e) {
    setupNotice = { kind: "failed", message: errorText(e) };
  }
  choosing = false;
  renderSetup(true);
  void refreshHints(true);
}

/** Draws the setup line from state. Called on events only; nothing ticks. */
function renderSetup(announce = false): void {
  renderAsk();
  const box = $("setup");
  const text = $("setup-text");
  const bar = $<HTMLProgressElement>("setup-progress");
  const running = setup !== null;
  box.hidden = !running && !setupNotice;
  $("setup-cancel").hidden = !running;
  bar.hidden = !running;
  $("setup-open").hidden = setupNotice?.kind !== "failed" || running;
  $("setup-dismiss").hidden = !setupNotice || running;
  delete box.dataset.tone;
  let line = "";
  if (setup) {
    const pct = setup.total > 0 ? Math.min(100, Math.floor((setup.received / setup.total) * 100)) : 0;
    setupPercent = pct;
    bar.value = pct;
    line = setup.total > 0 ? t("setup.progress", { percent: pct, size: setupSize(setup) }) : t("setup.starting");
  } else if (setupNotice?.kind === "done") {
    box.dataset.tone = "ok";
    line = talkHotkey ? t("setup.done", { keys: talkHotkey }) : t("setup.doneNoKeys");
  } else if (setupNotice?.kind === "failed") {
    box.dataset.tone = "error";
    const message = setupNotice.message;
    line = message ? t("setup.failed", { message }) : t("setup.failedNoMessage");
  }
  if (text.textContent !== line) text.textContent = line;
  // Screen readers hear the start and the outcome, not every percent.
  if (announce) $("setup-live").textContent = running ? t("setup.starting") : line;
}

function onSetupProgress(p: { id: string; received: number; total: number }): void {
  if (!setup || p.id !== setup.id) return; // a manual download from settings: not the bar's business
  setup = { id: p.id, received: p.received, total: p.total };
  const pct = p.total > 0 ? Math.min(100, Math.floor((p.received / p.total) * 100)) : 0;
  if (pct !== setupPercent) renderSetup();
}

function onVoiceSetup(p: { id: string; state: "started" | "done" | "cancelled" | "failed"; message: string | null }): void {
  if (p.state === "started") {
    setup = { id: p.id, received: 0, total: 0 };
    setupDone = true; // a download only starts once a language was chosen (here or in settings)
    setupNotice = null;
    setupPercent = -1;
  } else {
    setup = null;
    setupNotice =
      p.state === "done" ? { kind: "done" } : p.state === "failed" ? { kind: "failed", message: p.message ?? "" } : null;
    if (p.state === "done") voiceReady = true;
  }
  renderSetup(true);
  void refreshHints(true); // the "download a voice model" hint depends on this
}

/** The "ready" line is a one-off: any key press or click in the bar clears it. */
function clearDoneNotice(): void {
  if (setupNotice?.kind !== "done") return;
  setupNotice = null;
  renderSetup();
}

/** Checks what is missing. Runs when the bar is shown, not on a timer. */
async function refreshHints(force = false): Promise<void> {
  if (hintsBusy) {
    if (force) hintsAgain = true; // state changed mid-check: check once more afterwards
    return;
  }
  const now = Date.now();
  const quiet = hintsShown === 0 && setupDone !== false; // nothing was missing last time
  if (!force && hintsCheckedAt && quiet && now - hintsCheckedAt < HINT_RECHECK_MS) return;
  hintsBusy = true;
  try {
    const [perms, settings, mcp, hasKey, models] = await Promise.all([
      api.getPermissions().catch(() => null),
      api.getSettings().catch(() => null),
      api.getMcpInfo().catch(() => null),
      api.hasApiKey().catch(() => null),
      api.voiceModels().catch(() => null),
    ]);

    const hints: Hint[] = [];
    if (perms && platform === "macos" && (!perms.screen_recording || !perms.accessibility)) {
      hints.push({ id: "permissions", text: "hint.permissions", section: "permissions", optional: false });
    }
    if (settings && mcp && hasKey !== null) {
      if (settings.provider === "claude_code" && !mcp.claude_found) {
        hints.push({ id: "provider", text: "hint.claudeMissing", section: "connection", optional: false });
      } else if (settings.provider === "anthropic_api" && !hasKey) {
        hints.push({ id: "provider", text: "hint.keyMissing", section: "connection", optional: false });
      }
    }
    if (settings) {
      const wasDone = setupDone;
      // A download in flight means a language was chosen, whatever a stale read says.
      setupDone = settings.voice_setup_done !== false || setup !== null;
      if (setupDone !== wasDone) renderAsk();
      if (!setupDone && !recsLoaded) void loadRecs();
      const hadKeys = talkHotkey;
      talkHotkey = settings.talk_hotkey;
      handsFreeSetting = settings.voice_hands_free === true;
      if (hadKeys !== talkHotkey && setupNotice) renderSetup();
    }
    if (models) {
      voiceReady = models.some((m) => m.downloaded);
      modelSizes = Object.fromEntries(models.map((m) => [m.id, m.size_mb]));
      if (setup) renderSetup();
    }
    if (models && !models.some((m) => m.downloaded)) {
      // While the automatic download runs (or has just failed, which has its
      // own line), the setup line stands in for this hint.
      if (!setup && !setupNotice && setupDone !== false && !choosing) {
        hints.push({ id: "voice-model", text: "hint.voiceModel", section: "voice", optional: true });
      }
    } else if (perms && !perms.microphone) {
      hints.push({ id: "microphone", text: "hint.microphone", section: "permissions", optional: true });
    } else if (models && settings?.voice_hands_free === true) {
      // Voice is ready and listens continuously: say once, kindly, what
      // that means for other voices in the room and for the bill.
      hints.push({ id: "always-listening", text: "hint.alwaysListening", optional: true });
    }

    const visible = hints.filter((x) => !(x.optional && dismissed(x.id)));
    hintsEl.replaceChildren(
      ...visible.map((x) => {
        const li = h("li", { class: "hint box" });
        const section = x.section;
        if (section) {
          const open = h("button", { type: "button", class: "hint-open" }, t(x.text));
          open.addEventListener("click", () => openSettings(section));
          li.append(open);
        } else {
          li.append(h("p", { class: "hint-open hint-note" }, t(x.text)));
        }
        if (x.optional) {
          const close = h("button", { type: "button", class: "icon-btn icon-btn-small hint-dismiss", "aria-label": t("hint.dismiss"), title: t("hint.dismiss") });
          close.append(closeIcon());
          close.addEventListener("click", () => {
            dismiss(x.id);
            li.remove();
            hintsShown -= 1;
            hintsEl.hidden = hintsShown <= 0;
            promptInput.focus();
          });
          li.append(close);
        }
        return li;
      }),
    );
    hintsShown = visible.length;
    hintsEl.hidden = visible.length === 0;
    hintsCheckedAt = now;
  } finally {
    hintsBusy = false;
    if (hintsAgain) {
      hintsAgain = false;
      void refreshHints(true);
    }
  }
}

// ------------------------------------------------------- moving the window

const NO_DRAG = "input, button, select, textarea, a, progress, [data-no-drag]";

/** True when a press on this element should move the window. */
function isDragTarget(target: EventTarget | null): boolean {
  if (!(target instanceof Element)) return false;
  return target.closest("[data-drag]") !== null && target.closest(NO_DRAG) === null;
}

/**
 * The window moves when you press on the grip, on the bar's padding and
 * status line, or on the card's header: anywhere that is not a control or
 * selectable text. We call startDragging ourselves instead of using Tauri's
 * drag-region attribute, which only covers the exact element it is on and
 * also toggles maximise on a double click.
 */
function wireDragging(): void {
  // The shell follows the pointer itself for as long as the button is down.
  // That is steadier than asking the system to start a window drag from
  // here: by the time such a request arrives, the press it refers to is old
  // and the drag often does not start.
  const root = document.documentElement;
  let dragging: number | null = null;
  const end = () => {
    if (dragging === null) return;
    dragging = null;
    root.classList.remove("dragging");
    void api.barDragEnd().catch(() => undefined);
  };
  document.addEventListener("pointerdown", (e) => {
    if (e.button !== 0 || !isDragTarget(e.target)) return;
    e.preventDefault(); // keep the text field focused and never start a text selection
    dragging = e.pointerId;
    try {
      root.setPointerCapture(e.pointerId); // so the release reaches us wherever it happens
    } catch {
      /* not fatal: the shell also watches the button */
    }
    root.classList.add("dragging");
    void api.barDragStart().catch(() => undefined);
  });
  for (const type of ["pointerup", "pointercancel", "lostpointercapture"] as const) {
    document.addEventListener(type, (e) => {
      if (e.pointerId === dragging) end();
    });
  }
  window.addEventListener("blur", end);
  // A press on a drag area must never select text or do anything else.
  document.addEventListener("mousedown", (e) => {
    if (isDragTarget(e.target)) e.preventDefault();
  });
  document.addEventListener("dblclick", (e) => {
    if (isDragTarget(e.target)) e.preventDefault();
  });
}

// ------------------------------------------------------------ window size

function wireAutoSize(): () => void {
  const win = getCurrentWindow();
  let last = 0;
  const fit = () => {
    const height = Math.min(MAX_WINDOW_HEIGHT, Math.ceil(document.body.getBoundingClientRect().height));
    if (height < 1 || height === last) return;
    last = height;
    win.setSize(new LogicalSize(BAR_WIDTH, height)).catch(() => {
      last = 0; // try again on the next change
    });
  };
  // Fires only when the layout actually changes; nothing runs while idle.
  new ResizeObserver(fit).observe(root);
  return () => {
    last = 0;
    fit();
  };
}

// --------------------------------------------------------------- language

/** Re-render every piece of text in place. The input, an open confirmation
 *  card (and its focus) and the session state are left exactly as they are. */
function applyLanguage(lang: Lang): void {
  setLang(lang);
  applyStrings();
  const open = logOpen || logLoading;
  syncLogToggle(open);
  if (confirmQueue.length > 1) {
    $("confirm-more").textContent = t("confirm.more", { count: confirmQueue.length - 1 });
  }
  render();
  renderSetup();
  void refreshHints(true);
  if (open) {
    closeLog(); // entries are rebuilt from the shell's history in the new language
    void openLog();
  }
}

// ------------------------------------------------------------------- main

async function main(): Promise<void> {
  await ensureBackend("bar");
  // The shell has already resolved "auto" to a real language.
  const info = await api.appInfo().catch(() => null);
  if (info) {
    platform = info.platform;
    setLang(info.lang);
  }
  applyStrings();

  root = $("root");
  bar = $("bar");
  promptInput = $<HTMLInputElement>("prompt");
  micBtn = $<HTMLButtonElement>("mic");
  stopBtn = $<HTMLButtonElement>("stop");
  resumeBtn = $<HTMLButtonElement>("resume");
  statusEl = $("status");
  logEl = $("log");
  logList = $("log-list");
  logEmpty = $("log-empty");
  logToggle = $<HTMLButtonElement>("log-toggle");
  hintsEl = $("hints");
  card = $("confirm");
  denyBtn = $<HTMLButtonElement>("confirm-deny");

  const refit = wireAutoSize();
  render();

  $("prompt-form").addEventListener("submit", (e) => {
    e.preventDefault();
    void submit();
  });
  wireMic();

  // Both buttons disappear once they have done their job; keyboard focus goes
  // back to the text field instead of being lost with them.
  stopBtn.addEventListener("click", () => {
    api.stopSession().catch((e) => {
      fail("status.error", e);
      render();
    });
    promptInput.focus();
  });
  resumeBtn.addEventListener("click", () => {
    api.resumeSession().catch((e) => {
      fail("status.error", e);
      render();
    });
    promptInput.focus();
  });
  $("open-settings").addEventListener("click", () => openSettings());
  // Same as Escape while idle, but always available: a run keeps going in the background.
  $("hide").addEventListener("click", () => void api.hideBar().catch(() => undefined));
  logToggle.addEventListener("click", () => {
    if (logOpen || logLoading) closeLog();
    else void openLog();
  });

  $("confirm-allow").addEventListener("click", () => answerConfirm(true));
  denyBtn.addEventListener("click", () => answerConfirm(false));

  $("setup-cancel").addEventListener("click", () => {
    api.voiceCancelSetup().catch((e) => {
      fail("status.error", e);
      render();
    });
    promptInput.focus();
  });
  $("setup-open").addEventListener("click", () => openSettings("voice"));
  $("ask-skip").addEventListener("click", () => {
    setupDone = true;
    dismiss("voice-model"); // "not now" also means: do not nag with the download hint
    renderAsk();
    api.voiceSkipSetup().catch((e) => {
      fail("status.error", e);
      render();
    });
    promptInput.focus();
  });
  wireDragging();
  $("setup-dismiss").addEventListener("click", () => {
    setupNotice = null;
    renderSetup();
    void refreshHints(true);
    promptInput.focus();
  });
  // Capture phase, so the "ready" line goes on the very next interaction.
  document.addEventListener("keydown", clearDoneNotice, true);
  document.addEventListener("pointerdown", clearDoneNotice, true);

  document.addEventListener("keydown", (e) => {
    const confirming = confirmQueue.length > 0;
    if (e.key === "Escape") {
      e.preventDefault();
      if (confirming) answerConfirm(false);
      else if (busy()) stopEverything("Escape pressed during a request");
      else if (voice === "listening" && micOwned) {
        handsFree = false;
        micCancel();
      } else if (guard && !busy()) {
        handsFree = false;
        void guardEnd();
      }
      else if (!busy() && voice === "off") void api.hideBar().catch(() => undefined);
      return;
    }
    // While a card is open, Enter only ever acts on the button that has focus
    // (Deny by default). It can never approve from anywhere else.
    if (confirming && e.key === "Enter" && !(e.target instanceof HTMLButtonElement && card.contains(e.target))) {
      e.preventDefault();
    }
  });

  await Promise.all([
    events.onSessionEvent(onSessionEvent),
    events.onConfirmRequest(onConfirmRequest),
    events.onConfirmClosed(onConfirmClosed),
    events.onTalkKey((down) => {
      if (micOwned) return; // the mic button is already recording
      voice = down ? "listening" : "transcribing";
      if (down) outcome = null;
      render();
    }),
    events.onVoicePartial((text) => {
      // Words as they are spoken. Only while listening: a late one must not
      // overwrite the final text or something the user is typing.
      // While a request is carried out the words are shown too, so it is
      // plain that the microphone hears them, but never over typed text.
      const watching = guard && (livePreview || promptInput.value === "");
      if ((voice !== "listening" && !watching) || !text) return;
      livePreview = true;
      promptInput.value = text;
      promptInput.classList.add("previewing");
      promptInput.scrollLeft = promptInput.scrollWidth; // keep the newest words in view
    }),
    events.onTranscript((text) => {
      if (micOwned) return;
      voice = "off";
      handleTranscript(text);
    }),
    events.onSettingsChanged(({ lang, settings }) => {
      if (settings?.talk_hotkey) talkHotkey = settings.talk_hotkey;
      if (typeof settings?.voice_hands_free === "boolean") {
        handsFreeSetting = settings.voice_hands_free;
        if (!handsFreeSetting) {
          handsFree = false;
          void guardEnd();
        }
      }
      if (typeof settings?.voice_setup_done === "boolean") setupDone = settings.voice_setup_done;
      applyLanguage(lang);
    }),
    events.onVoiceSetup(onVoiceSetup),
    events.onDownloadProgress(onSetupProgress),
    events.onBarShown(() => {
      refit();
      if (confirmQueue.length > 0) denyBtn.focus();
      else {
        promptInput.focus();
        promptInput.select();
      }
      void refreshHints();
    }),
    // "Talk to OnTheFly" from the menu bar icon: the same as a click on the
    // microphone (same guards and hints; nothing if it is already listening).
    events.onBarQuick((quick) => {
      // A small triangle joins the quick box to the icon it opened from.
      const shellRect = root.getBoundingClientRect();
      root.classList.toggle("quick", quick !== null);
      root.classList.toggle("quick-above", quick?.above === true);
      if (quick) {
        // Keep the triangle clear of the rounded corners.
        const x = Math.min(Math.max(quick.x - shellRect.left, 20), shellRect.width - 20);
        root.style.setProperty("--caret-x", `${x}px`);
      }
    }),
    events.onBarTalk(() => {
      listenBegin();
    }),
  ]);

  window.addEventListener("focus", () => void refreshHints());

  // Pick up an automatic download that started before this window was ready.
  setup = setup ?? (await api.voiceSetupStatus().catch(() => null));
  renderSetup();
  try {
    session = (await api.getStatus()).state;
  } catch (e) {
    fail("status.error", e);
  }
  render();
  void refreshHints(true);
}

void main();
