# OnTheFly

Open-source desktop control for Claude, by voice or text. Ask in a small floating bar, and Claude sees your screen and uses your mouse and keyboard to do it. Built with Tauri 2 and Rust for macOS and Windows.

> **Status: early development (0.1.0).** The macOS build runs and its safety layer, local server, providers and voice engine are tested, but screen capture and input have not yet been verified end to end on a real screen. The Windows backend compiles but has never been run. Do not rely on it yet.

## How it connects to Claude

You bring your own Claude. Nothing is bundled and there is no OnTheFly account.

| Connection | What you need | Cost |
| --- | --- | --- |
| Claude Code | Claude Code installed and signed in | Uses your existing plan |
| Anthropic API key | A key from the Anthropic Console, stored in the OS keychain | Pay per use |

OnTheFly also runs a local MCP server (127.0.0.1 only, bearer token), so any MCP client can drive it. Settings → Connection shows the command that registers it with your own Claude Code session.

## Safety

An AI with your mouse and keyboard needs brakes. These are on by default:

- **Take over at any time.** Clicking or pressing a key pauses it. Only you can resume, from the bar. (With the real-pointer setting, moving the mouse pauses it too.)
- **Stop.** Press Escape twice, or the Stop button, or the tray menu.
- **Ask first.** It asks before clicks on destructive-looking controls, typing into password fields, quit and delete shortcuts, anything in a terminal or system settings app, and links that carry data. A stricter mode asks before every action.
- **One action at a time.** While a confirmation is on screen nothing else can run, so the model cannot approve its own request.
- **Blocked apps.** Name apps it must never act in.
- **Passwords** are kept out of logs, confirmations and what the model is shown.

These rules catch mistakes; they are not a sandbox. A hostile web page can still mislead a model in ways no label check will see. Watch what it does, and use "ask before every action" for anything sensitive.

## What it can do

Everything a mouse and keyboard can: click, double-click, right-click, long-press, drag along a path, scroll, hold keys and buttons, type in any language, and press shortcuts that follow your keyboard layout. It can target the window in front, open menus, the menu bar, the Dock or taskbar, on any monitor.

- **Ghost pointer.** OnTheFly shows its own pointer and presses standard controls through the accessibility system, so your pointer stays where it is. Where an app needs a real click, your pointer is borrowed briefly and put back.
- **Shortcut memory.** It reads each app's shortcuts from its menus, remembers them, and prefers one shortcut over several clicks. You can add your own in settings.
- **English and Vietnamese** interface, confirmations and voice.

The operating system does not let any app like this control the login or lock screen, administrator prompts, or some password fields.

## Voice

Push-to-talk speech-to-text runs on your computer with Whisper (whisper.cpp). Nothing you say is sent anywhere by the voice engine. The default model downloads by itself on first launch (you can cancel), and every download is checksum-verified:

| Model | Download | Good for |
| --- | --- | --- |
| large-v3-turbo | 574 MB | Default. Best accuracy in every language, including Vietnamese |
| small | 190 MB | Lighter; acceptable for other languages |
| base | 60 MB | English only in practice |
| tiny | 32 MB | Quick English commands on slow machines |

The microphone is open only while you hold the talk shortcut or the microphone button, and the model is unloaded after five idle minutes.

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

**macOS is built on a Mac**, not on CI: `scripts/build-mac.sh` (add `--open` to launch the result). Set `APPLE_SIGNING_IDENTITY` to a certificate from `security find-identity -v -p codesigning` so the privacy permissions you grant survive rebuilds; without it the app is signed ad hoc and macOS asks again after each rebuild. OnTheFly runs on macOS 12.3 or later.

**Windows is checked on CI**: the `Windows check` workflow builds and tests on a Windows runner. It runs only when started by hand, is skipped while the repository is private, and stores nothing.

On macOS, grant OnTheFly Screen Recording and Accessibility in System Settings → Privacy & Security when asked. Screenshots need macOS 14 or later.

Default shortcuts: `Ctrl+Alt+Space` shows or hides the bar, hold `Ctrl+Alt+T` to talk. Both can be changed in settings.

## Layout

| Path | What it is |
| --- | --- |
| `crates/onthefly-types` | The shared contract: types and traits |
| `crates/onthefly-control` | Safety layer (the only way to reach the OS) |
| `crates/onthefly-macos`, `crates/onthefly-windows` | Screen, accessibility and input per OS |
| `crates/onthefly-agent` | Tools, local MCP server, Claude Code and API providers |
| `crates/onthefly-voice` | Whisper push-to-talk |
| `src-tauri` | The app shell: windows, tray, shortcuts |
| `src` | The bar and settings UI (TypeScript, no framework) |

Linux is planned after macOS and Windows.

## Licence

MIT or Apache-2.0, at your option.
