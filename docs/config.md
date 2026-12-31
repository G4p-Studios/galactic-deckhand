# Galactic Deckhand configuration design

Written 30 December 2026, before the WxDragon window exists, so the
app is built to this rather than inventing settings as it goes.

Two rules above everything:

1. Secrets never live in a config file. API keys and access tokens
   go in Windows Credential Manager. LiveChatter kept keys in plain
   JSON in a `.livechatter` folder; Deckhand does not repeat that.
2. Every setting must be reachable by keyboard and announce itself
   in words in a screen reader. A feature only counts as done when
   Alex has verified it in NVDA.

## Where things live

- Settings, no secrets: a JSON file in the per-user app data folder,
  `%APPDATA%\Galactic Deckhand\settings.json` on Windows. Human
  readable, safe to back up, safe to share in a bug report. If the
  file is missing or malformed, Deckhand starts with defaults and
  says so in words; it never refuses to start over a settings file.
- Secrets: Windows Credential Manager, generic credentials, one per
  provider or source, target names prefixed so they are findable:
  - `Galactic Deckhand: OpenAI API key`
  - `Galactic Deckhand: Cloudflare API token`
  - `Galactic Deckhand: Google Cloud API key`
  - `Galactic Deckhand: AWS access key ID`
  - `Galactic Deckhand: AWS secret access key`
  - `Galactic Deckhand: ElevenLabs API key`
  - `Galactic Deckhand: OpenAI compatible API key`, for any other service
  - `Galactic Deckhand: Mastodon account`, what signing in gave
  - `Galactic Deckhand: dashboard sign-in`, the code and what signed in
    phones hold
  - `Galactic Deckhand: YouTube OAuth refresh token` if stream
    control is built later
- Sound packs: folders beside the app, `sounds\Default` shipping
  with the LiveChatter sounds, custom packs as sibling folders.
- Logs: `%APPDATA%\Galactic Deckhand\logs\`, one file per stream,
  plain text, chat and spoken lines with timestamps. The Log tab
  reads the current stream's log; old logs are the user's to delete.

The console demo is the one exception: it takes a key from the
`DECKHAND_API_KEY` environment variable because it has no settings
UI. That is a developer convenience, not a model for the app, and
the demo never prints or stores the key.

## Settings by tab

The window follows the LBot layout Alex saw Liam demonstrate:
Main, Log, Mix, Rules, Devices, Usage. Settings live where they are
used, not in a separate maze.

### Main

Live operation, minimal settings:

- Sources list: YouTube, AudioPub and Mastodon, each saying in words what
  it's doing or waiting for, such as connected, ready, or no link
  entered. Space or Enter turns one on or off, straight away if chat is
  being read, and that's remembered.
- Unified chat list, display names not handles, source named when
  there are several.
- Buttons with shortcuts: start or stop reading chat, check in, talk to Deckhand,
  stop talking.
- Speak text field: type it, Deckhand says it exactly as written.
- Talk to Deckhand, also Ctrl+T and a global hotkey set with File,
  Global hotkey: press to talk, press again to send.
- Listening to microphone checkbox, for hands-free voice input. Not
  built yet.
- Guest microphone: named co-host, co-host narration checkbox.
- Save Deckhand audio to recording folder checkbox, with folder
  picker.
- Reading mode: read every message, summaries only, or both.

### Log

- List of everything Deckhand said this stream, newest last.
- Clear log button.
- Save log when reading stops checkbox, default on.
- Log folder shown in words, with an open folder button.

### Mix

What the stream hears, separate from what the streamer hears:

- Deckhand voice volume for the stream mix.
- Sound cue volume for the stream mix.
- Subtitles on or off, font size, bottom or top placement. These
  map to the overlay page query parameters.
- Overlay port, default 8765, so the OBS browser source URL stays
  stable between streams. The subtitles and dashboard URLs are
  shown in words with copy buttons.
- Dashboard access: loopback only by default, with a checkbox to let
  phones on the same network in. Either way the dashboard needs the
  sign-in code shown here, once for each phone, and making a new code
  signs every phone out. Five wrong codes shut it for a minute.

### Rules

- Standing rules list, add rule, remove rule, clear all rules.
- Empty state announced: "No standing rules set."
- Rules are injected into every summary and answer prompt and
  override personality when they conflict.
- Blocked words list and blocked users list, the filters.
- Strip URLs from spoken chat checkbox, default on.
- Maximum spoken message length, default 280 characters.

### Devices

Separate pickers, like Liam's Devices tab:

- Talk microphone, for voice input.
- Stream microphone, the one OBS hears, named for the co-host
  feature.
- Playback device for the streamer's own ears.
- Deckhand voice and sound cues output device, so OBS can capture
  the bot on its own channel.
- Apply and refresh buttons. Changing a device mid-stream must
  announce success or failure in words, never fail silently.
- Sound pack picker, with the pack described in words including
  any missing sounds. A missing file is silence, never a crash.

### Usage

Read-only honesty, no settings except pricing:

- AI calls, input and output tokens, and cost in cents by purpose:
  summary and answer separately.
- Text to speech characters, transcription minutes.
- Optional price fields, cents per million input and output tokens,
  so cost can be computed. Zero means unknown; the tab then shows
  tokens with zero cost rather than inventing a number.
- Reset usage button, for per-stream accounting.

## Personality

In File, Personality:

- Name: what the streamer calls the bot, default Deckhand. It's on the
  Ask and Talk buttons, the dashboard, in the log and in announcements,
  and the bot is told it's who they mean. The program itself is still
  Galactic Deckhand.
- Snark level: Off, Mild, Full. Default Full. Liam toned LBot down
  and his viewers mourned the jerk era; Deckhand keeps the snark in
  and lets other streamers turn it down if they want.

## Provider settings

LiveChatter's choices, behind traits in `deckhand-providers`. Keys are
all entered in File, Accounts and keys, and models are chosen from the
service's own list, in a combo box that can also be typed in.

- Summaries and answers: OpenAI, Cloudflare Workers AI, or any other
  OpenAI compatible address, which covers local servers such as Ollama
  and LM Studio. Settings: which one, each one's model, and pricing.
- Voice: a Windows voice, the streamer's screen reader, OpenAI, Google
  Cloud, Amazon Polly, ElevenLabs, or another OpenAI compatible speech
  endpoint. Settings: which one, and each one's voice and model. Polly's
  voices are listed once for each engine, as the engines' prices differ.
  A screen reader doesn't say when it has finished, so its lines are
  timed by their length.
- OpenAI's speech endpoint closes on 6 January 2027. Deckhand uses its
  replacement, a realtime model told to read the line out word for word.
- Speech to text: this PC, with Whisper, or OpenAI. Settings: which
  of the two, which Whisper model, and which of OpenAI's. Whisper's models are only downloaded when the
  user agrees, and are kept in
  `%LOCALAPPDATA%\Galactic Deckhand\models`. If Whisper fails, Deckhand
  says so; it never sends a recording online without being set to.
- Summary interval in seconds and message count threshold, either
  can be zero to disable. Proactive summaries speak up on their
  own; check-in works on demand regardless.
- What the bot is told is in `crates/deckhand-providers/src/prompts.rs`.
  The job comes before the personality, summaries are at most three
  sentences, and snark is one remark at the end. Three or fewer missed
  messages are read out word for word instead, with no AI. A model needs
  to be big enough to follow it: `gemma3:1b` isn't, `gemma4:e2b` is.
- Speech queue maximum length, default 20. Catch-up age in seconds
  for skipping stale chat, with the skipped count announced.

## Source settings

- YouTube: stream URL or video id. Reading needs no sign in and no
  API quota. Nothing to store.
- Mastodon: File, Mastodon account signs in on the server's own page in
  the browser, which hands the answer straight back to Deckhand. Nothing
  to copy, and Deckhand never sees the password. What it gets is kept in
  Credential Manager, and signing out has the server forget it. Mentions
  and replies only, which can be turned off without signing out.
- AudioPub: username or stream link. Reading needs no sign in, so
  there is no token.
- Discord, TeamTalk, Telegram: later, via Galactic API. No settings
  until that exists; do not build placeholder UI for it.

## What is deliberately not configurable

- The quoting rule. Summaries quote people exactly or not at all.
  That is a correctness promise, not a preference.
- Queue discipline. Priorities, dedupe and catch-up behaviour are
  the product. Queue length and catch-up age are tunable; the rules
  themselves are not.
- Key storage location. Credential Manager only. No "store key in
  file" fallback, however convenient it would be.
