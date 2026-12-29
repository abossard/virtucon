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

On macOS, allow Accessibility, Input Monitoring and Screen Recording for Pointback when
asked, and Microphone and Speech Recognition if you turn voice on. An ad-hoc signed build
asks again after each rebuild.

## Use

| To do this | Do this |
|------------|---------|
| Start or stop and hand off | `Ctrl+Alt+Shift+F`, or the tray / menu bar icon |
| Stop without sending | `Ctrl+Alt+Shift+X` |
| Mark something | Circle it with the pointer, or hold `Ctrl+Shift` and drag |
| Mark text | Select it, or underline or strike through it |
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

Pointing while you talk counts too: every remark records where the pointer was, what was
under it and a picture of that moment, whether or not you drew a mark.

Each mark is highlighted on screen with the elements it touched, and a short panel says
what went into the record, for example the button label, the chapter and the file line.
Nothing asks for an answer, so your train of thought is not interrupted.

A taken-back mark stays in the record and is labelled as taken back.

## What a session contains

A folder under `~/Pointback`:

| File | Content |
|------|---------|
| `feedback.md` | How the session developed, then marks, remarks and your actions in order, then the original files |
| `session.json`, `timeline.jsonl` | The same as data, with every action and its time |
| `shots/`, `crops/` | Screenshots, clean and with marks, and a cut-out per mark |
| `drawing.svg`, `flow.mmd` | What you drew, and the arrows and order as a Mermaid chart |

For each mark: accessibility labels and roles of the touched elements, marked text with its
chapter path, and matching lines in your original files. Pointback searches the folders in
`[sources] roots` and the project folder of the agent that the window goes to.

"How the session developed" lists facts only: things you returned to, words such as
"actually" or "maybe" that you used, what you took back, pauses, and the order of windows.
Sentiment is a word-list match and shows the words it matched.

## Send feedback to an agent

Edit the config file (`pointback config` prints its path). The
[example](config.example.toml) shows every setting. Changes apply when the next session
starts, except hotkeys and the mark key, which need a restart.

```toml
[[agents]]
name = "webapp"
kind = "claude"                 # claude | codex | copilot | vscode | command | clipboard
project = "~/work/webapp"
approach = "clarify-first"      # or "start-obvious"

[[routes]]                      # which marks go where; first match wins
title = "localhost:3000"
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
block writing, and Codex can ask to leave its read-only sandbox.

Why the instructions say this: [research notes](docs/research.md).

## Privacy

- Sessions stay on your computer until you hand them to an agent. An agent sends what it
  reads to its provider.
- Typed text is never recorded, only that keys were pressed and which shortcuts were used.
- Password fields have no value in the record.
- A password manager (`exclude_apps`) is not read while in front: no text, no elements,
  no remarks. On Windows it is also blacked out in screenshots where it is visible.
- Screenshots show the whole display. Close what should not be seen.
- With several agents, each gets only its own marks, and other windows are blacked out in
  its screenshots. A window lying on top of its window can still show.
- Voice is off by default. Turn it on in the menu, or with `[voice] enabled = true`. On
  Windows it uses Microsoft's online speech recognition. On macOS it runs on the device
  where the language supports that, and otherwise on Apple's servers.

## What has been verified

| Part | How |
|------|-----|
| Gestures, chapter and file lookup, sentiment, rendering, engine, handoff | Automated tests; `pointback demo` runs a whole session on a simulated screen |
| Windows app | Built here and driven with simulated input under Wine, which lacks most accessibility features |
| Windows and macOS on real machines | By the `Pointback` GitHub workflow: build, tests and self-test |
| Voice | Not run anywhere |
| Gesture thresholds | Tuned on generated strokes, not on real hand movement |
| Agents following the instructions | Not tried |

## Layout

| Folder | Content |
|--------|---------|
| `crates/core` | Everything that does not touch the OS; `platform.rs` is the seam |
| `crates/platform-windows` | Win32, UI Automation, GDI capture, speech |
| `crates/platform-macos` | AppKit, Accessibility, ScreenCaptureKit, speech |
| `crates/app` | The `pointback` command |
