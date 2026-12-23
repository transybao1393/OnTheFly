<p align="center">
  <img src="design/app-icon.svg" alt="OnTheFly logo" width="128" height="128">
</p>

<h1 align="center">OnTheFly</h1>

<p align="center">
  Let an AI model use your computer for you, by voice or text.<br>
  Open source, and tiny: the whole app is a 4.9 MB download.
</p>

<p align="center">
  <a href="https://github.com/transybao1393/OnTheFly/releases"><img src="https://img.shields.io/badge/release-v0.8.0-C1121F" alt="Release v0.8.0"></a>
  <a href="https://github.com/transybao1393/OnTheFly/releases"><img src="https://img.shields.io/badge/download-4.9%20MB-success" alt="Download size: 4.9 MB"></a>
  <a href="#licence"><img src="https://img.shields.io/badge/license-MIT-blue" alt="License: MIT"></a>
  <img src="https://img.shields.io/badge/macOS-12.3%2B%20%C2%B7%20Apple%20Silicon-black?logo=apple" alt="macOS 12.3 or later, Apple Silicon">
  <img src="https://img.shields.io/badge/notarised-by%20Apple-success" alt="Notarised by Apple">
  <img src="https://img.shields.io/badge/interface-EN%20%C2%B7%20VI%20%C2%B7%20JA-informational" alt="Interface in English, Vietnamese and Japanese">
</p>

<p align="center">
  <b>English</b> · <a href="README.vi.md">Tiếng Việt</a> · <a href="README.ja.md">日本語</a>
</p>

Ask in a small floating bar, and the model sees your screen and uses your mouse and keyboard to do it. You choose the model: Claude, OpenAI's models, or one running on your own computer.

## See it

These clips show the real interface. The requests in them are simulated, so nothing on screen is a recording of a live desktop.

**Ask in plain words.** Type a request; every step OnTheFly takes is listed as it happens.

![A typed request being carried out, with the activity list open](docs/media/request.gif)

**Or just talk.** Words appear as you say them, and a pause sends the request. While it works, the same button stops everything.

![Speaking a request, then stopping it with the one button](docs/media/voice.gif)

**It asks before anything that cannot be undone.** You see what will happen and why it is asking.

![A confirmation card before sending an email](docs/media/confirm.gif)

**Take over at any time.** Touch your mouse or keyboard and it pauses until you say resume.

![The bar pausing when the user takes over, then resuming](docs/media/take-over.gif)

**Its own pointer.** OnTheFly shows a labelled ghost pointer for what it does, so you can always tell its actions from yours.

![The ghost pointer moving, clicking, dragging and scrolling](docs/media/ghost-pointer.gif)

## Download

**macOS (Apple Silicon):** get `OnTheFly_0.8.0_arm64.dmg` from the [Releases page](https://github.com/transybao1393/OnTheFly/releases), open it and drag OnTheFly into Applications. The app is signed and notarised by Apple. Needs macOS 12.3 or later (14 or later for screenshots).

**Windows (preview):** `OnTheFly_0.8.0_x64-setup.exe` is on the same page. It is built and tested on CI but has never been run on a real Windows computer, and it is not code-signed, so SmartScreen will warn about it.

The first time you choose a voice language, OnTheFly downloads the speech model for it. Nothing else is downloaded.

## Choose your model

You bring your own model. Nothing is bundled and there is no OnTheFly account.

| Connection | What you need | Cost |
| --- | --- | --- |
| Claude Code | Claude Code installed and signed in | Uses your existing plan |
| Anthropic API key | A key from the Anthropic Console | Pay per use |
| OpenAI or compatible | An OpenAI API key, or the address of a compatible server such as Ollama or LM Studio | Pay per use for OpenAI; free for a local model |

API keys are stored in the operating system's keychain, never in a settings file. A model used through the OpenAI-compatible connection must be able to read images and call tools.

With Claude Code you can name the model in settings. Leave it empty for Claude Code's own default, or enter `sonnet` or `haiku` for faster replies.

### Use OnTheFly from another AI program

OnTheFly also runs a local MCP server (127.0.0.1 only, bearer token), so a program that has its own model can use OnTheFly's mouse and keyboard tools. Settings → Connection shows what to copy for Claude Code, Codex and Gemini CLI, and the raw address and header for anything else. The ChatGPT app cannot connect this way, because it only reaches servers on the internet.

## Safety

An AI with your mouse and keyboard needs brakes. These are on by default:

- **Take over at any time.** Clicking or pressing a key pauses it. Only you can resume, from the bar. (With the real-pointer setting, moving the mouse pauses it too.)
- **Stop.** One button: while a request is being carried out, the microphone button becomes the stop button. Pressing Escape twice or the tray menu also stops it.
- **Ask first.** It asks before clicks on destructive-looking controls, typing into password fields, quit and delete shortcuts, anything in a terminal or system settings app, and links that carry data. It also asks before typing card details on a site that is not for paying. A short search on a well-known search site opens without asking. A stricter mode asks before every action.
- **A no is final.** When you decline, or do not answer within a minute, the request ends there. Nothing further is done for it, so the model cannot reach the same result another way.
- **One action at a time.** While a confirmation is on screen nothing else can run, so the model cannot approve its own request.
- **Blocked apps.** Name apps it must never act in.
- **Passwords** are kept out of logs, confirmations and what the model is shown.

These rules catch mistakes; they are not a sandbox. A hostile web page can still mislead a model in ways no label check will see. Watch what it does, and use "ask before every action" for anything sensitive.

## What it can do

Everything a mouse and keyboard can: click, double-click, right-click, long-press, drag along a path, scroll, hold keys and buttons, type in any language, and press shortcuts that follow your keyboard layout. It can target the window in front, open menus, the menu bar, the Dock or taskbar, on any monitor.

- **Ghost pointer.** OnTheFly shows its own pointer and presses standard controls through the accessibility system, so your pointer stays where it is. Where an app needs a real click, your pointer is borrowed briefly and put back.
- **Reads the page.** In Chrome, other Chromium browsers and Electron apps such as VS Code or Slack, OnTheFly asks for the page's own list of buttons, links and fields while it works, so the model acts on named controls instead of guessing from a picture.
- **Several steps at once.** The model can send a whole plan in one go: open a page, wait for a button to appear, click it, type, and handle things that may or may not show up, such as a cookie banner. Fewer round trips to the model means a request finishes sooner: about half the time in our own tests.
- **Knows what each site is for.** OnTheFly ships with a map of 60 kinds of site and app, and knows which kind about 700 sites and 500 apps are: a video platform, a marketplace, a bank. For each kind it knows the pages, what each one offers, what comes next and what needs your say-so, so the model plans the whole path at once instead of studying the screen. A site it has not met is noted once, on your computer only, and you can clear those notes in settings.
- **Shortcut memory.** It ships with a built-in catalogue of shortcuts, reads each app's own from its menus, and prefers one shortcut over several clicks.
- **English, Vietnamese and Japanese** interface and confirmations. Other system languages fall back to English.
- **Above everything.** The bar and the ghost pointer stay on top, including over full-screen apps.
- **Out of the way.** Hide the bar into the menu bar (the tray on Windows). Click the icon for a quick voice and text box; right-click for the menu.

The operating system does not let any app like this control the login or lock screen, administrator prompts, or some password fields.

## Voice

Speech-to-text runs on your computer with Whisper (whisper.cpp). Nothing you say is sent anywhere by the voice engine.

- **Keeps listening.** Press the microphone once; OnTheFly hears when you pause, carries out the request, and goes on listening the whole time. Anything you say while it works is the next request and replaces the one in progress, so other voices or a video near the microphone can do the same. Push-to-talk is still there on a shortcut.
- **Live text.** Your words appear in the bar as you speak.
- **Names it should know.** A built-in list of app and site names (and your own, in settings) helps it spell names such as VnExpress correctly.
- **Your microphone.** Pick which one to use; OnTheFly warns you if it hears nothing from it.

On first launch you choose the language you speak, and the matching model downloads with a progress bar. Models are never bundled with the app, and every download is checksum-verified:

| Model | Download | Good for |
| --- | --- | --- |
| large-v3-turbo | 574 MB | Default. Best accuracy in every language, including Vietnamese |
| small | 190 MB | Lighter; acceptable for other languages |
| base | 60 MB | English only in practice |
| tiny | 32 MB | Quick English commands on slow machines |

The microphone is open only while OnTheFly is listening (the microphone button turns red), and the model is unloaded after five idle minutes.

## Light on resources

No polling, no continuous screen capture, no background timers. The screen is captured only when the model asks to look, and the accessibility tree is preferred over screenshots where it is enough.

## Build from source

Needs Rust (stable), Node 22+, pnpm and CMake. On macOS also Xcode command line tools; on Windows the MSVC build tools and LLVM.

```sh
pnpm install
pnpm tauri dev      # run in development
pnpm tauri build    # make an installer
cargo test --workspace
```

**macOS is built on a Mac**, not on CI: `scripts/build-mac.sh` (add `--open` to launch the result). Set `APPLE_SIGNING_IDENTITY` to a certificate from `security find-identity -v -p codesigning` so the privacy permissions you grant survive rebuilds; without it the app is signed ad hoc and macOS asks again after each rebuild. OnTheFly runs on macOS 12.3 or later. A release build writes no log file. For tracing a bug, `scripts/build-mac.sh --trace` makes a build that writes a diagnostic log (timings and counts only, never audio, transcripts or what you typed); `scripts/notarize-mac.sh` refuses to notarise such a build.

**Windows is checked on CI**: the `Windows check` workflow builds and tests on a Windows runner. It also builds the Windows installer and keeps it with the run for 7 days. It runs only when started by hand and is skipped while the repository is private.

On macOS, grant OnTheFly Screen Recording and Accessibility in System Settings → Privacy & Security when asked. Screenshots need macOS 14 or later.

Default shortcuts: `Ctrl+Alt+Space` shows or hides the bar, hold `Ctrl+Alt+T` to talk. Both can be changed in settings.

## Layout

| Path | What it is |
| --- | --- |
| `crates/onthefly-types` | The shared contract: types and traits |
| `crates/onthefly-control` | Safety layer (the only way to reach the OS) |
| `crates/onthefly-macos`, `crates/onthefly-windows` | Screen, accessibility and input per OS |
| `crates/onthefly-agent` | Tools, local MCP server, and the Claude Code, Anthropic and OpenAI-compatible providers |
| `crates/onthefly-voice` | Recording, pause detection and Whisper |
| `src-tauri` | The app shell: windows, tray, shortcuts |
| `src` | The bar and settings UI (TypeScript, no framework) |
| `design` | Icon source drawings |

Linux is planned after macOS and Windows.

## Licence

MIT. See [LICENSE](LICENSE).
