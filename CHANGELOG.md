# Changelog

## 0.8.0

Faster requests, and OnTheFly now knows where it is.

**New**

- Knows what each site and app is for. A built-in map of 60 kinds of site and application (video platform, marketplace, bank, email and more) with their pages, what each page offers, what comes next, what asks you first and what to be careful about. About 700 sites and 500 applications are mapped to a kind. The model gets these notes with every look and at the start of every request, so it can plan the whole path at once.
- Learns new places. A site or app that is not in the map is noted once, as a kind from OnTheFly's own list, and kept on your computer. The list is under Shortcuts in settings, with a button to forget it all.
- Reads the page. In Chrome, other Chromium browsers and Electron apps, OnTheFly asks for the page's own buttons, links and fields, so the model acts on named controls instead of guessing from a picture.
- Several steps at once. The model can send a whole plan in one call: open a page, wait for a control, click, type, and handle things that may or may not appear. A request can end with the last step, without another round trip.
- Choose the model that Claude Code uses, in settings.

**Safety**

- A no is final. When you decline an action, or do not answer within a minute, the request ends there.
- Typing card details on a site that is not for paying asks first.
- A short search on a well-known search site opens without asking. Other links that carry data still ask.
- The notes about sites never remove a question. What the model may record about a place is a form checked against OnTheFly's own lists, and only about the place in front.

**Changed**

- Licence: MIT only (was MIT or Apache-2.0).

**Downloads**

- macOS, Apple Silicon: `OnTheFly_0.8.0_arm64.dmg`, signed with a Developer ID and notarised by Apple. macOS 12.3 or later; screenshots need macOS 14 or later.
- Windows, 64-bit (preview): `OnTheFly_0.8.0_x64-setup.exe`. It builds and passes its tests on a Windows runner, but it has never been run on a real Windows computer. It is not code-signed, so SmartScreen warns about it.

**Known limits**

- Tested by its author on one Mac only.
- Reading a page's address works on macOS only. On Windows only applications are recognised, not sites.
- The kinds of site in the settings list are shown in English.
- The OpenAI-compatible connection has been tested against a simulated server only.
- Each request starts fresh: the model does not remember earlier requests.

## 0.1.0 (first release)

The first public build.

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
