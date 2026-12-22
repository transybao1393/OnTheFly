# Changelog

## 0.1.0 (first release)

The first public build. Early: see the status note in the README before relying on it.

**What it does**

- Ask by text or voice in a small floating bar; the model sees the screen and uses the mouse and keyboard.
- Choose the model: Claude through Claude Code, the Anthropic API, or any OpenAI-compatible server (OpenAI, or a model on your own computer).
- Other AI programs can drive OnTheFly through its local MCP server.
- Voice runs on your computer with Whisper. The speech model is downloaded the first time you choose a language; it is not bundled.
- Listening is continuous: the microphone stays open before, during and after a request, and anything said while it works is the next request.
- One button: the microphone button becomes the stop button while a request is being carried out.
- A labelled ghost pointer shows what OnTheFly is doing.
- It asks before actions that cannot be undone, and pauses when you touch the mouse or keyboard.
- Interface in English, Vietnamese and Japanese.
- Hides into the menu bar; click the icon for a quick voice and text box.

**Downloads**

- macOS, Apple Silicon: `OnTheFly_0.1.0_arm64.dmg`, signed with a Developer ID and notarised by Apple. macOS 12.3 or later; screenshots need macOS 14 or later.
- Windows: no download yet. The Windows backend compiles but has never been run.

**Known limits**

- Tested by its author on one Mac only.
- The OpenAI-compatible connection has been tested against a simulated server only.
- Each request starts fresh: the model does not remember earlier requests.
- A release build writes no log file. A build made with `scripts/build-mac.sh --trace` writes a diagnostic log for tracing bugs.
