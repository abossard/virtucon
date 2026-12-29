# Pointback

Point at what an AI made, say what you think, and hand that to the agent.

Pointback is a tray app (Windows) and menu bar app (macOS). While a session runs you use
the software under review as usual, circle things, and speak or type remarks. Pointback
shows at once what it captured, records it as facts, and gives the record to Claude Code,
Codex or Copilot. The app records. The agent interprets.

## Status

First version. See [what has been verified](#what-has-been-verified) before you rely on it.

## Build

You need [Rust](https://rustup.rs) 1.88 or newer.

```sh
cargo build --release                 # Windows: target/release/pointback.exe
packaging/macos/bundle.sh             # macOS 14 or newer: target/Pointback.app
pointback init                        # write an example config file
pointback selftest out                # check what works on this computer
```

Neither build step puts `pointback` on your `PATH`. Run it as `target\release\pointback.exe`
(Windows) or `target/Pointback.app/Contents/MacOS/pointback` (macOS).

On macOS, allow Accessibility, Input Monitoring and Screen Recording for Pointback when
asked, and Microphone and Speech Recognition if you turn voice on. An ad-hoc signed build
asks again after each rebuild.

## Use

| To do this | Do this |
|------------|---------|
| Start or stop and hand off | `Ctrl+Alt+Shift+F`, or the tray / menu bar icon |
| Stop without sending | `Ctrl+Alt+Shift+X` |
| Mark something | Circle it with the pointer, or hold `Ctrl+Shift` and drag |
| Mark text | Select it, or hold `Ctrl+Shift` and underline or strike through it |
| Show a connection or order | Hold `Ctrl+Shift` and draw an arrow |
| Type a remark | `Ctrl+Alt+Shift+N` (your system's dictation works in the box) |
| Good / bad | `Ctrl+Alt+Shift+Up` / `Down` |
| Take back the last mark | `Ctrl+Alt+Shift+Z` |
| Screenshot now | `Ctrl+Alt+Shift+S` |

On a Mac, `Alt` is `Option`. On keyboards with `AltGr`, use the left `Alt` for letter keys,
so that typing characters never triggers Pointback.

The tray or menu bar menu also has **Listen to my voice** (your speech becomes timed
remarks), **Open last session** and **Send last session**. To look before you send, stop
with `Ctrl+Alt+Shift+X`, read the session, then send it, or set `send_on_stop = false`.

Pointing while you talk counts too. A remark also records, where it can, where the pointer
was, what was under it and a recent picture of the screen. You need not draw a mark.

Each mark is highlighted on screen with the elements it touched, and a short panel says
what went into the record, for example the button label, the chapter and the file line.
Nothing asks for an answer, so you can carry on with your train of thought.

A taken-back mark stays in the record and is labelled as taken back.

## What a session contains

A folder under `~/Pointback`:

| File | Content |
|------|---------|
| `feedback.md` | How the session developed, then marks, remarks and your actions in order, then the original files |
| `session.json`, `timeline.jsonl` | The same as data, with the recorded actions and their times (pointer movement sampled, typing and scrolling grouped) |
| `shots/`, `crops/` | Screenshots, clean and with marks, and a cut-out per mark |
| `drawing.svg`, `flow.mmd` | What you drew, and the arrows and order as a Mermaid chart |

For each mark, as far as they can be found: accessibility labels and roles of the touched
elements, marked text with its chapter path, and matching lines in your original text files
(not Word or PDF). Pointback searches the folders in `[sources] roots` and the project folder
of the agent that the window goes to.

"How the session developed" lists what was counted: things you returned to, words from
fixed lists such as "actually" or "maybe", what you took back, thumbs, pauses, and the order
of windows.
Sentiment is a word-list match and shows the words it matched.

## Send feedback to an agent

Edit the config file (`pointback config` prints its path). The
[example](config.example.toml) shows every setting. Changes apply when the next session
starts, hotkeys and the mark key included. So after changing those, start that session with
the old toggle key or from the menu. A voice choice made in the menu overrides
`[voice] enabled` until you quit.

```toml
[[agents]]
name = "webapp"
kind = "claude"                 # claude | codex | copilot | vscode | command | clipboard
project = "~/work/webapp"
approach = "clarify-first"      # or "start-obvious"

[[routes]]                      # which marks go where; first match wins
url = "localhost:3000"
agent = "webapp"

[routing]
default_agent = "webapp"
```

With no agent configured, stopping a session puts a short prompt on the clipboard.

Pointback writes the session to `<project>/.pointback/inbox/` and starts the agent with a
one-line prompt. The instructions it writes for the agent ask it to:

- read the whole session before changing anything,
- treat your feedback as thinking in progress, where not every remark is a goal,
- reply with what is settled, still open and dropped, quoting your words,
- ask a few concrete questions, and label its own ideas as proposals,
- change nothing until you agree (`clarify-first`), or start on obvious points only
  (`start-obvious`),
- account for every point after building.

These are instructions, not a lock. The plan modes of Claude Code and Copilot do not fully
block writing, and Codex can ask to leave its read-only sandbox. A `command` agent and a
prompt you paste yourself get no restriction at all.

Why the instructions say this: [research notes](docs/research.md).

## Privacy

- Sessions stay on your computer until they are handed to an agent. By default that happens
  when you stop a session. An agent sends what it reads to its provider. With voice on,
  audio may go to Microsoft or Apple while you record.
- Keystrokes are not logged as text, only that keys were pressed and which shortcuts were
  used. What you type can still be recorded as it appears on screen: in screenshots, field
  values, and marked or selected text. Notes you type into Pointback are recorded as remarks.
- Fields that the app reports as password fields have no value in the record. A password
  shown as plain text is not protected.
- Apps listed in `exclude_apps` are not read while in front: no text, no elements, no
  remarks. By default these are 1Password, Bitwarden, KeePass, LastPass and Keychain Access.
  Other password managers, web vaults and browser extensions are not recognised unless the
  app name matches.
- Listed apps are also kept out of screenshots: on Windows blacked out where they are
  visible, on macOS left out by ScreenCaptureKit. Where ScreenCaptureKit fails, macOS
  takes the picture with `screencapture`, which cannot leave an app out, so there is then
  no screenshot while one of these apps has a window on screen.
- Screenshots show the whole display. Close what should not be seen.
- When a session touches the work of more than one agent (by marks, remarks or routes),
  each gets only its own marks, and other windows are blacked out in its screenshots.
  Otherwise the screenshots are not cut, so windows that no route names show too. A window
  lying on top of an agent's window can still show.
- The full session stays in `~/Pointback`. When a session is split, an agent without a
  project folder is pointed to a subfolder of it.
- Voice is off by default. Turn it on in the menu, or with `[voice] enabled = true`. On
  Windows it uses Microsoft's online speech recognition. On macOS it runs on the device
  where the language supports that, and otherwise on Apple's servers.

## What has been verified

| Part | How |
|------|-----|
| Gestures, chapter and file lookup, sentiment, rendering, engine, handoff | Automated tests; `pointback demo` runs a whole session on a simulated screen |
| Windows | On a GitHub runner (Windows Server 2025): lint, tests, build, and a self-test of screen capture, UI Automation, overlay and password protection |
| Windows input: hotkeys, hooks, tray, note box, starting agents | Only under Wine, with simulated input |
| macOS on Intel | On a GitHub runner (macOS 15) with permissions already granted: lint, tests, build, and a self-test of screen capture, accessibility, overlay and event tap; `Pointback.app` was packaged |
| macOS input: menu, hotkeys, mouse events, note panel, permission prompts, the packaged app | Not run |
| macOS on Apple silicon | Not run yet |
| Voice | Not run anywhere |
| Gesture thresholds | Tuned on generated strokes, not on real hand movement |
| Agents following the instructions | Not tried |

The built apps are attached to each run of the `Pointback` GitHub workflow.

## Layout

| Folder | Content |
|--------|---------|
| `crates/core` | Everything that does not touch the OS; `platform.rs` is the seam |
| `crates/platform-windows` | Win32, UI Automation, GDI capture, speech |
| `crates/platform-macos` | AppKit, Accessibility, ScreenCaptureKit, speech |
| `crates/app` | The `pointback` command |
