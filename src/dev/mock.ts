// DEV ONLY. A stand-in for the Rust shell so the UI can be looked at in a
// plain browser with `pnpm dev`. Loaded by a dynamic import behind
// import.meta.env.DEV (see dom.ts), so it is not in the production bundle.
//
// URL switches:
//   ?first=1            nothing set up yet (no permissions, no Claude Code, no voice model)
//   ?platform=windows   pretend to be Windows
//   overlay.html: ?bg=dark|light picks the stand-in desktop, ?still=1 turns the demo loop off
//   ?ask=1              the first-launch "which language will you speak?" question is unanswered
//                       (no voice model yet); &have=base marks a model as already downloaded
//   ?setup=run          a language-driven download is already running; &setupAt=40 starts it at 40%
//   ?setup=failed       downloads started by choosing a language fail part-way
//   ?takeover=1         every simulated run pauses once, as if you had touched the mouse
//   ?lang=vi | ja       start in Vietnamese or Japanese (ui_language "vi" / "ja"); the simulated run speaks it too
// Prompts containing these words change the simulated run:
//   "send"  -> asks for confirmation     "pause" -> pauses as if you took over
//   "fail"  -> the run fails             "error" -> submit_prompt itself is rejected
// window.__otfMock exposes emit() and a few shortcuts for poking at states.

import { emit } from "@tauri-apps/api/event";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import type {
  ConfirmRequest,
  McpInfo,
  PermissionState,
  SessionEvent,
  SessionState,
  Settings,
  VoiceModelInfo,
} from "../api";
import type { Lang } from "../strings";

const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

export function install(label: "bar" | "settings" | "overlay"): void {
  const params = new URLSearchParams(location.search);
  const first = params.has("first");
  const platform = params.get("platform") === "windows" ? "windows" : "macos";
  const startParam = params.get("lang");
  const startLang: Lang = startParam === "vi" || startParam === "ja" ? startParam : "en";
  /** What the shell would do: the setting, or the system language when "auto"; anything else is English. */
  const resolveLang = (): Lang => {
    const tag = settings.ui_language === "auto" ? navigator.language.toLowerCase().split(/[-_]/)[0] : settings.ui_language;
    return tag === "vi" || tag === "ja" ? tag : "en";
  };
  /** Text the model or the shell would produce, in the language of the run. */
  const say = (en: string, vi: string, ja: string) => ({ en, vi, ja })[resolveLang()];
  document.documentElement.classList.add("dev-browser");

  let settings: Settings = {
    provider: "claude_code",
    anthropic_model: "",
    claude_code_model: "",
    openai_base_url: "",
    openai_model: "",
    confirm_mode: "risky_only",
    bar_hotkey: "Ctrl+Space",
    talk_hotkey: "Ctrl+Shift+Space",
    voice_model: "base",
    voice_language: "auto",
    mcp_port: 47821,
    blocked_apps: first ? [] : ["1Password"],
    ui_language: startLang,
    pointer_mode: "ghost",
    voice_microphone: "",
    voice_hands_free: true,
    voice_names: "",
    voice_setup_done: false,
    custom_shortcuts: first ? [] : [{ app: "Finder", keys: "cmd+shift+g", action: { en: "Go to folder", vi: "Đi tới thư mục", ja: "フォルダへ移動" }[startLang] }],
  };
  const perms: PermissionState = { screen_recording: !first, accessibility: !first, microphone: !first };
  const learnedPlaces = [
    { name: "small-shop.example", kind: "marketplace", is_site: true },
    { name: "Sổ tay", kind: "notes", is_site: false },
  ];
  const mcp: McpInfo = {
    url: "http://127.0.0.1:47821/mcp",
    claude_command: 'claude mcp add --transport http onthefly http://127.0.0.1:47821/mcp --header "Authorization: Bearer 0123456789abcdef0123456789abcdef0123456789abcdef"',
    claude_found: !first,
    clients: [{"id": "claude", "name": "Claude Code", "kind": "command", "file": "", "text": "claude mcp add --transport http onthefly http://127.0.0.1:47821/mcp --header \"Authorization: Bearer 0123456789abcdef0123456789abcdef0123456789abcdef\""}, {"id": "codex", "name": "Codex (OpenAI)", "kind": "file", "file": "~/.codex/config.toml", "text": "[mcp_servers.onthefly]\nurl = \"http://127.0.0.1:47821/mcp\"\nhttp_headers = { \"Authorization\" = \"Bearer 0123456789abcdef0123456789abcdef0123456789abcdef\" }"}, {"id": "gemini", "name": "Gemini CLI", "kind": "file", "file": "~/.gemini/settings.json", "text": "{\n  \"mcpServers\": {\n    \"onthefly\": {\n      \"httpUrl\": \"http://127.0.0.1:47821/mcp\",\n      \"headers\": {\n        \"Authorization\": \"Bearer 0123456789abcdef0123456789abcdef0123456789abcdef\"\n      }\n    }\n  }\n}"}, {"id": "other", "name": "", "kind": "manual", "file": "", "text": "URL: http://127.0.0.1:47821/mcp\nTransport: Streamable HTTP\nAuthorization: Bearer 0123456789abcdef0123456789abcdef0123456789abcdef"}],
  };
  let hasKey = false;
  const models: VoiceModelInfo[] = [
    { id: "tiny", name: "Tiny", size_mb: 43, multilingual: true, downloaded: false, note: "Shell note (English), replaced by the UI." },
    { id: "base", name: "Base", size_mb: 78, multilingual: true, downloaded: !first, note: "Shell note (English), replaced by the UI." },
    { id: "small", name: "Small", size_mb: 190, multilingual: true, downloaded: false, note: "Shell note (English), replaced by the UI." },
    { id: "large-v3-turbo", name: "Large v3 Turbo", size_mb: 574, multilingual: true, downloaded: false, note: "Shell note (English), replaced by the UI." },
  ];

  // ---- voice setup: a download starts when a speech language is chosen
  const setupMode = params.get("setup"); // "run": one is already running; "failed": downloads fail part-way
  const setupAt = Number(params.get("setupAt") ?? "0");
  const ask = params.has("ask") || first; // the first-launch question has not been answered
  let autoSetup: { id: string; received: number; total: number } | null = null;
  let setupRun = 0; // bumped to cancel the running simulation
  if (ask || setupMode === "run") for (const m of models) m.downloaded = false;
  for (const id of (params.get("have") ?? "").split(",")) {
    const m = models.find((x) => x.id === id);
    if (m) m.downloaded = true;
  }
  settings.voice_setup_done = !ask;
  /** The shell's mapping. The UI never knows it; it asks voice_recommendation. */
  const recommend = (language: string) => models.find((x) => x.id === (language === "en" ? "base" : "large-v3-turbo"))!;
  const startDownload = (m: VoiceModelInfo, fromPercent: number, announce: boolean) => {
    const total = m.size_mb * 1_000_000;
    const run = ++setupRun;
    autoSetup = { id: m.id, received: (total * fromPercent) / 100, total };
    void (async () => {
      await sleep(announce ? 0 : 400); // at page load, let the page subscribe first
      if (announce) await emit("voice://setup", { id: m.id, state: "started", message: null });
      for (let pct = fromPercent + 2; pct <= 100; pct += 2) {
        await sleep(120);
        if (run !== setupRun) return;
        autoSetup = { id: m.id, received: (total * pct) / 100, total };
        await emit("voice://download", { ...autoSetup });
        if (setupMode === "failed" && pct >= fromPercent + 30) {
          autoSetup = null;
          await emit("voice://setup", {
            id: m.id,
            state: "failed",
            message: say("The connection dropped during the download.", "Mất kết nối mạng khi đang tải.", "ダウンロード中に接続が切れました。"),
          });
          return;
        }
      }
      autoSetup = null;
      m.downloaded = true;
      await emit("voice://setup", { id: m.id, state: "done", message: null });
    })();
  };
  if (setupMode === "run") {
    // A download already in flight when the window opens (no "started" event is seen).
    settings.voice_setup_done = true;
    settings.voice_language = startLang;
    settings.voice_model = recommend(settings.voice_language).id;
    startDownload(recommend(settings.voice_language), setupAt, false);
  }

  let state: SessionState = "idle";
  let actions = 0;
  let runSeq = 0;
  const log: SessionEvent[] = [];
  const confirmWaiters = new Map<string, (approved: boolean) => void>();

  const send = (e: SessionEvent) => {
    log.push(e);
    if (log.length > 500) log.shift();
    void emit("session://event", e);
  };
  const setState = (s: SessionState) => {
    state = s;
    send({ kind: "status_changed", status: { state, actions_taken: actions } });
  };
  /** Wait here while paused or stopped. */
  const gate = async () => {
    while (state !== "running") await sleep(100);
  };
  const act = async (summary: string, intent: string | null, ok = true, message = "") => {
    await gate();
    send({ kind: "action_started", summary, intent });
    await sleep(600);
    await gate();
    actions += 1;
    send({ kind: "action_finished", summary, ok, message });
  };
  const confirm = (req: Omit<ConfirmRequest, "id">) =>
    new Promise<boolean>((resolve) => {
      const id = `confirm-${Date.now()}-${confirmWaiters.size}`;
      confirmWaiters.set(id, resolve);
      void emit("confirm://request", { id, ...req });
    });

  async function run(prompt: string): Promise<void> {
    const run_id = `run-${++runSeq}`;
    actions = 0;
    send({ kind: "run_started", run_id, prompt });
    setState("running");
    await sleep(300);
    send({ kind: "observed", app: "Notes", window_title: say("All iCloud", "Tất cả iCloud", "すべての iCloud"), with_screenshot: true, elements: 42 });
    const opening = say("I can see Notes is open. |I'll start a new note |and write that down.", "Tôi thấy Ghi chú đang mở. |Tôi sẽ tạo một ghi chú mới |rồi viết danh sách vào đó.", "メモが開いています。|新しいメモを作成して、|そこに書き込みます。");
    for (const text of opening.split("|")) {
      await sleep(200);
      send({ kind: "assistant_text", run_id, text });
    }
    send({ kind: "pointer", display: 0, x: 0.4, y: 0.3, pointer: "click" });
    send({ kind: "future_kind_this_ui_does_not_know" } as unknown as SessionEvent);
    await act(say("Click “New Note” in Notes", "Bấm “Ghi chú mới” trong Ghi chú", "メモで「新規メモ」をクリック"), say("Start a fresh note for the list", "Tạo một ghi chú mới cho danh sách", "リスト用に新しいメモを作成する"));
    if (/pause|tạm dừng|一時停止/i.test(prompt) || params.has("takeover")) {
      setState("paused");
      await gate();
    }
    await act(say("Type “Milk, eggs, coffee”", "Gõ “Sữa, trứng, cà phê”", "「牛乳、卵、コーヒー」と入力"), say("Write the shopping list", "Viết danh sách mua sắm", "買い物リストを書く"));
    if (/send|gửi|送信/i.test(prompt)) {
      const sendSummary = say("Click “Send” in Mail", "Bấm “Gửi” trong Mail", "メールで「送信」をクリック");
      const approved = await confirm({
        summary: say("Click “Send” in Mail, to anna@example.com", "Bấm “Gửi” trong Mail, gửi tới anna@example.com", "メールで「送信」をクリック（宛先: anna@example.com）"),
        reason: say("This sends an email, which cannot be undone.", "Thao tác này gửi một email đi và không thể hoàn tác.", "メールが送信されます。この操作は取り消せません。"),
        intent: say("Email the shopping list to Anna as you asked", "Gửi danh sách mua sắm cho Anna qua email như bạn yêu cầu", "ご依頼のとおり、買い物リストを Anna にメールで送る"),
        action: { type: "click", x: 812, y: 96 },
      });
      if (approved) await act(sendSummary, say("Send the email", "Gửi email", "メールを送信する"));
      else send({ kind: "action_finished", summary: sendSummary, ok: false, message: say("You said no.", "Bạn đã từ chối.", "拒否されました。") });
    }
    if (/fail/i.test(prompt)) {
      await act("Click “Share”", null, false, "The button was not found on screen.");
      send({ kind: "run_finished", run_id, ok: false, message: "I could not find the Share button.", cost_usd: null });
    } else {
      await sleep(200);
      const done = say("Done. Your shopping list is in a new note.", "Xong. Danh sách mua sắm của bạn đã nằm trong một ghi chú mới.", "完了しました。買い物リストを新しいメモに書きました。");
      send({ kind: "assistant_text", run_id, text: "\n" + done });
      send({ kind: "run_finished", run_id, ok: true, message: done, cost_usd: 0.03 });
    }
    setState("idle");
  }

  const handlers: Record<string, (a: Record<string, unknown>) => unknown> = {
    app_info: () => ({ version: "0.8.0-dev", platform, lang: resolveLang() }),
    get_settings: () => structuredClone(settings),
    save_settings: (a) => {
      settings = structuredClone(a.settings as Settings);
      console.info("[mock] save_settings", settings);
      void emit("settings://changed", { settings: structuredClone(settings), lang: resolveLang() });
    },
    set_api_key: (a) => {
      hasKey = Boolean(a.key);
    },
    has_api_key: () => hasKey,
    set_openai_key: () => undefined,
    has_openai_key: () => false,
    get_permissions: () => ({ ...perms }),
    open_permission_settings: (a) => {
      // Pretend the person allowed it; shows up on the next window focus.
      perms[a.kind as keyof PermissionState] = true;
      console.info("[mock] open_permission_settings", a.kind);
    },
    submit_prompt: (a) => {
      const text = String(a.text);
      console.info("[mock] submit_prompt");
      if (/error/i.test(text)) throw "No connection to Claude. Check Settings → Connection.";
      void run(text); // bumps runSeq before its first await
      return `run-${runSeq}`;
    },
    get_status: () => ({ state, actions_taken: actions }),
    stop_session: () => {
      console.info("[mock] stop_session");
      setState("stopped");
    },
    resume_session: () => setState("running"),
    confirm_response: (a) => {
      const id = String(a.id);
      confirmWaiters.get(id)?.(Boolean(a.approved));
      confirmWaiters.delete(id);
    },
    get_action_log: () => structuredClone(log),
    voice_setup_status: () => (autoSetup ? { ...autoSetup } : null),
    voice_recommendation: (a) => {
      const m = recommend(String(a.language));
      return { id: m.id, size_mb: m.size_mb, downloaded: m.downloaded };
    },
    voice_choose_language: (a) => {
      const m = recommend(String(a.language));
      if (autoSetup && autoSetup.id !== m.id) {
        const old = autoSetup.id;
        setupRun++;
        autoSetup = null;
        void emit("voice://setup", { id: old, state: "cancelled", message: null });
      }
      settings.voice_language = String(a.language);
      settings.voice_model = m.id;
      settings.voice_setup_done = true;
      void emit("settings://changed", { settings: structuredClone(settings), lang: resolveLang() });
      if (!m.downloaded && !autoSetup) startDownload(m, 0, true);
    },
    voice_skip_setup: () => {
      settings.voice_setup_done = true;
      void emit("settings://changed", { settings: structuredClone(settings), lang: resolveLang() });
    },
    voice_cancel_setup: () => {
      if (!autoSetup) return;
      const id = autoSetup.id;
      setupRun++;
      autoSetup = null;
      void emit("voice://setup", { id, state: "cancelled", message: null });
    },
    voice_start: () => {
      console.info("[mock] voice_start");
      if (!models.some((m) => m.downloaded)) throw "No voice model is installed.";
    },
    voice_until_silence: async () => {
      await new Promise((r) => setTimeout(r, 2500));
      return "ended";
    },
    voice_stop: async (a) => {
      console.info("[mock] voice_stop, listen on:", a.listenOn === true);
      await sleep(700);
      return "Open Notes and write a shopping list";
    },
    voice_cancel: () => console.info("[mock] voice_cancel"),
    voice_models: () => structuredClone(models),
    voice_download_model: async (a) => {
      const m = models.find((x) => x.id === a.id);
      if (!m) throw "Unknown model";
      const total = m.size_mb * 1_000_000;
      for (let i = 1; i <= 20; i++) {
        await sleep(150);
        void emit("voice://download", { id: m.id, received: (total * i) / 20, total });
      }
      m.downloaded = true;
    },
    voice_delete_model: (a) => {
      const m = models.find((x) => x.id === a.id);
      if (m) m.downloaded = false;
    },
    get_mcp_info: () => ({ ...mcp }),
    learned_places: () => learnedPlaces.map((p) => ({ ...p })),
    forget_places: () => {
      learnedPlaces.length = 0;
    },
    open_settings_window: (a) => {
      window.open(`/settings.html${location.search}#${a.section ? String(a.section) : "connection"}`, "onthefly-settings");
    },
    hide_bar: () => console.info("[mock] hide_bar"),
    bar_drag_start: () => console.info("[mock] bar_drag_start"),
    ui_trace: (a) => console.info("[trace]", String(a.message)),
    voice_microphones: () => [
      { name: "Studio Microphone", default: true },
      { name: "Virtual Loopback", default: false },
    ],
    bar_drag_end: () => console.info("[mock] bar_drag_end"),
    quit_app: () => console.info("[mock] quit_app"),
  };

  const mock = {
    emit,
    lastSize: null as unknown,
    calls: [] as string[],
    pause: () => setState("paused"),
    confirm: () =>
      confirm({
        summary: "Delete 3 files from Documents",
        reason: "Deleting files cannot be undone.",
        intent: "Clean up the duplicates you mentioned",
        action: null,
      }),
    /** "Talk to OnTheFly" picked from the menu bar icon. */
    barTalk: () => emit("bar://talk"),
    barQuick: (x: number | null, above = false) => emit("bar://quick", x === null ? null : { x, above }),
    talk: async () => {
      await emit("voice://talk-key", true);
      await sleep(600);
      await emit("voice://talk-key", false);
      await sleep(600);
      await emit("voice://transcript", "Open Notes and write a shopping list");
    },
  };
  (window as unknown as { __otfMock: typeof mock }).__otfMock = mock;

  if (label === "overlay") {
    // A stand-in desktop behind the transparent page, and a demo loop of
    // pointer events (dev only; the real overlay has no timers).
    document.documentElement.style.background = params.get("bg") === "dark" ? "var(--charcoal)" : "var(--paper)";
    if (!params.has("still")) {
      const steps: [number, number, string, number][] = [
        [0.3, 0.3, "move", 700],
        [0.6, 0.4, "click", 1100],
        [0.2, 0.7, "press", 800],
        [0.5, 0.75, "drag", 700],
        [0.5, 0.75, "release", 900],
        [0.8, 0.5, "scroll", 1200],
        [0.97, 0.97, "click", 1200],
      ];
      void (async () => {
        await sleep(500);
        for (;;) {
          for (const [x, y, pointer, wait] of steps) {
            await emit("pointer://move", { x, y, pointer });
            await sleep(wait);
          }
          await emit("pointer://hide");
          await sleep(1200);
        }
      })();
    }
  }

  mockWindows(label);
  mockIPC(
    (cmd, payload) => {
      const args = (payload ?? {}) as Record<string, unknown>;
      mock.calls.push(cmd);
      if (mock.calls.length > 200) mock.calls.shift();
      if (cmd === "plugin:window|set_size") {
        mock.lastSize = args.value;
        return null;
      }
      if (cmd.startsWith("plugin:")) return null;
      const handler = handlers[cmd];
      if (!handler) throw `[mock] unknown command ${cmd}`;
      return handler(args);
    },
    { shouldMockEvents: true },
  );
}
