# Galactic Deckhand

Free and open source command ship for live broadcasting. The replacement
for LiveChatter, and an open answer to Liam Erven's LBot, which he kept
private. Anyone should be able to run their own command ship.

One window, all your chats in one list: YouTube, Mastodon and AudioPub
first, Discord, TeamTalk and Telegram later via Galactic API. The bot
reads chat, summarises what you missed, answers when you talk to it, and
everything it says appears as subtitles on your stream for sighted
viewers. The snarky humour stays in. Liam toned LBot down and his
viewers mourned the jerk era; Deckhand has a snark level setting,
default Full, and other streamers can turn it down if they want, or
give the bot a name of their own.

## Getting it

Download `deckhand_setup.exe` from the
[latest release](https://github.com/G4p-Studios/galactic-deckhand/releases/latest)
and run it. You need 64-bit Windows 10 or 11. Paste a YouTube link, press
Ctrl+E, and chat is read to you; nothing else has to be set up.

## Status

Version 1.0. It was built from the inside out: the speech queue
discipline is the heart of the thing, and it was proven before any
window existed. Alex checked the window and voice input in NVDA on
30 December 2026, and ran the first stream with it on New Year's Eve.
What's in each release is in `docs/releases`, and how it's configured is
in `docs/config.md`.

## Design

Rust workspace. Planned crates:

- `deckhand-core`, this crate. Message model, filters, speech queue,
  summary scheduling, standing rules, usage tracking. No UI, no network,
  no external dependencies, standard library only. Fully unit tested.
  Timestamps are seconds since the Unix epoch supplied by the caller,
  so the logic is deterministic.
- `deckhand-youtube`, done. InnerTube live chat polling from a video
  id or URL, Live chat feed token preferred over Top chat,
  continuation tokens, server recommended poll interval, reconnect
  with backoff and page refetch after repeated failures, dedupe by
  message id. Parses chat, Super Chats and stickers with amounts,
  memberships and gifted memberships, moderator and owner badges,
  deletions, bans and timeouts, pinned messages and mode changes.
  Unknown actions are ignored and counted. Reading needs no sign in
  and uses no Data API quota. Parser tested offline against fixture
  JSON in real InnerTube shapes, and live against a real stream on
  30 December 2026. Try it with
  `cargo run -p deckhand-youtube --example live_chat -- VIDEO_URL 30`.
- `deckhand-overlay`, done. Tiny local HTTP server. `/subtitles` is the OBS browser source: current spoken line
  only, bold white outlined text bottom centre, size and placement
  adjustable by query parameter, updates pushed over server-sent
  events, clears when the line ends. `/dashboard` is the phone
  command dashboard: stop talking, check in, talk, stop reading chat
  buttons, delivered to the app as events. The dashboard
  needs a sign-in code, shown on the Mix tab, once for each phone.
  Binds loopback by default. Phones on the same network can be let in,
  and then get the dashboard and nothing else. There is no encryption,
  so that's for a network you trust.
- `deckhand-sounds`, done. Event to file mapping and sound pack
  resolution, carrying over the LiveChatter sounds in
  `sounds/Default`: chat, donation, error, moderator, start, stop,
  summary, verified. A missing file is silence, never a crash, and
  the pack can describe what is missing in words. Playback itself
  belongs to the app crate.
- `deckhand-mastodon`, done. Signs in through the browser, asking only
  to read notifications and the account's own details, and polls
  notifications for mentions and replies, display names not handles, HTML
  stripped to plain text, dedupe, since-id watermark, backoff, and
  a rejected token stops polling with a clear event instead of
  retrying forever. Parser tested offline against fixtures; not yet
  live tested with a real account.
- `deckhand-audiopub`, done. Follows anyone's live stream on AudioPub,
  by username or link, without signing in, and waits for someone who
  isn't live yet. Asks for the chat every five seconds rather than
  holding AudioPub's event feed open, which would count as a listener.
  Joined a real stream on 30 December 2026, but nobody was chatting, so
  a real message is still to be seen.
- `deckhand-providers`, done. Brain and text to speech provider
  traits, one OpenAI compatible HTTP implementation covering OpenAI,
  Cloudflare Workers AI and local servers, LiveChatter's voices, which
  are OpenAI, Google Cloud, Amazon Polly and ElevenLabs, lists of each
  service's models and voices to choose from, snark level and standing
  rules injected into every prompt, exact quoting rule in the summary
  prompt, usage tracking wired into the core tracker, and fake
  providers for offline tests and the demo. Keys are supplied by the
  caller, held in memory only, and redacted in debug output. Tested
  against pretend services, and every real one has refused a wrong
  key; none has been used with a right one yet.
- `deckhand-cli`, done. Console demo proving the whole pipeline
  before the window: YouTube URL in, chat through filters into the
  speech queue, spoken lines printed in words, subtitles overlay URL
  for OBS, the sound that would play named rather than played,
  check-in summary and ask on demand when a provider is configured,
  and a plain refusal that keeps missed messages when none is.
  Dashboard buttons work too. `--demo --fake-provider` runs it all
  offline with synthetic chat. Provider key comes from the
  `DECKHAND_API_KEY` environment variable in the demo only; the app
  will use Windows Credential Manager, see `docs/config.md`.
- `deckhand-app`, done, and checked in NVDA by Alex. The program is
  `deckhand`. WxDragon tabbed window, same toolkit as Pubseed,
  inspired by the LBot layout: Main, Log, Mix, Rules, Devices, Usage.
  Unified cross-source list in the middle, display names not raw
  handles, source named on each line when there are several. Speaks with a Windows voice,
  which needs no key, the streamer's screen reader, or a service's
  voice, on the streamer's playback
  device and optionally on a second one for OBS. Settings are in
  `%APPDATA%\Galactic Deckhand`, secrets in Credential Manager.
  Talk to Deckhand with Ctrl+T, the dashboard, or a global hotkey,
  Ctrl+Alt+Shift+D to start with: press once to talk and again to
  send. The microphone is only open in between, for a minute at most.
  Whisper turns the recording into words on this PC, free and without
  sending it anywhere, once its model is downloaded; OpenAI can do it
  instead, chosen with File, Speech to text. Answering still needs a
  provider, which can be Ollama on the same PC. No guest microphone, always-on listening or
  audio recording yet.

Key ideas:

- Every spoken line is an event with text, source and priority. Speech
  is one consumer. The subtitles overlay, a local page added as an OBS
  browser source showing bold white outlined text bottom centre, is
  another. A phone command dashboard is a third.
- Speech queue with priorities. Donations, owner, moderator,
  membership, mentions and replies jump ahead of ordinary chat. The
  queue has a maximum length, configurable, default 20. When speech
  falls behind, ordinary chat drops into a buffer the summariser
  drains, so busy chat becomes a summary instead of an endless
  backlog. Catch-up mode skips stale chat, keeps the important lines,
  and the bot announces how many it skipped. Lines can interrupt the
  current line rather than queue behind it.
- Summaries cover only missed, unacknowledged messages, due by time or
  count, or on demand with a check-in button. Summaries must quote
  people exactly or not at all.
- Standing rules steer the bot live. Empty state is announced, never
  silence.
- Usage tab honesty: AI calls, tokens and cost by purpose, TTS
  characters, transcription minutes.
- API keys in Windows Credential Manager, never plain JSON.
- Summaries and TTS as provider traits, one provider each to start. An
  OpenAI compatible endpoint covers OpenAI, Cloudflare and local models.
- Sound packs carry over from LiveChatter.
- Stream control, posting, pinning, moderating, polls, going live, is
  a separate optional module behind YouTube OAuth sign in, built last.

## Accessibility rule

A feature only counts as done when it is fully keyboard operable and
reads correctly in a screen reader, verified in NVDA with Speech Viewer
and the live UI Automation tree, not assumed from the code. Content
before classification, words rather than symbols, nothing said twice.

## Build order

1. Core message model and speech queue with tests. Done.
2. InnerTube chat source, tested against a real live stream, reconnect
   and dedupe. Done.
3. WxDragon tabbed window. Done, NVDA tested by Alex.
4. Subtitles overlay page for OBS, then phone command dashboard. Done.
5. Mastodon and AudioPub sources, filters, sound packs. Done.
6. Summaries and voice input, one provider each, snark level setting.
   Provider traits, OpenAI compatible implementation and console
   demo done, and real playback. Voice input done, tested by
   Alex.
7. Installer and release, same pattern as Pubseed. Done with 1.0.
8. Stream control module, and Discord, TeamTalk, Telegram via
   Galactic API, only after the above is stable.

Goal: stable enough to release around New Year's Eve 2026 and run
regular streams through January 2027, proving it live every week.

## Building

```
cargo test
```

Rust stable. The core and sounds crates have no external dependencies,
and the overlay only getrandom, for its sign-in code. The YouTube, Mastodon, AudioPub and providers crates depend on
serde_json, because InnerTube and provider APIs are JSON and parsing
it as values means new fields and action types are ignored instead
of breaking the reader, and ureq, a small blocking HTTP client with
no async runtime to drag into the app. Ureq uses native TLS,
Schannel on Windows, so there is no NASM or C crypto build. It
honours HTTPS_PROXY and SSL_CERT_FILE for filtered networks.

The app:

```
cargo run -p deckhand-app
```

Building it needs what Pubseed needs: Visual Studio's C++ tools, LLVM,
Ninja, and CMake 4.2 or later. If another CMake comes first on your
PATH, set the `CMAKE` environment variable to the right `cmake.exe`.
The first build compiles wxWidgets and whisper.cpp, so it takes a while.
Build from inside the repository, so that `.cargo/config.toml` keeps
Whisper from being built for your processor alone.

A few tests need the internet, to prove that secure connections work,
and one needs a downloaded speech model and a recording to try it on,
named by the `DECKHAND_TEST_WAV` environment variable:

```
cargo test -- --ignored
```

Console demo:

```
cargo run -p deckhand-cli -- --demo --fake-provider
cargo run -p deckhand-cli -- YOUTUBE_LIVE_URL
```

Type `check-in`, `ask QUESTION`, `stop`, `usage` or `quit` while it
runs. Nothing is played aloud; sounds are named in words.

## Installer and updates

The installer needs [Inno Setup 6](https://jrsoftware.org/isinfo.php):

```
cargo build --release -p deckhand-app
iscc installer\deckhand.iss
```

It's written to `target\installer\deckhand_setup.exe`. The version comes
from `crates/deckhand-app/Cargo.toml`.

Deckhand looks for a new version when it starts, unless that's turned
off in the Help menu, and with Help, Check for updates. It looks at the
latest release on GitHub, shows what's new, and if you agree downloads
the new setup program, checks its signature, installs it out of sight
and starts again. The dialogs and the rest are ship-shape's.

### The signing key

Updates are signed with [minisign](https://jedisct1.github.io/minisign/).
Its public key, `installer/minisign.pub`, is built into the program, and
a build without that file doesn't check for updates. The pair is made
once, by the person who'll release:

```
minisign -G -p installer\minisign.pub -s $env:USERPROFILE\.minisign\deckhand.key
```

Commit `minisign.pub`. Never commit `deckhand.key`. Keep a backup of it
and its password somewhere safe: without them, no update can be made
that installed copies will accept.

### Publishing a release

1. Set the version in `crates/deckhand-app/Cargo.toml`.
2. Build the program, then the installer, as above.
3. Sign the installer. Building it again means signing it again.

   ```
   minisign -Sm target\installer\deckhand_setup.exe -x target\installer\deckhand_setup.exe.minisig -s $env:USERPROFILE\.minisign\deckhand.key
   ```

   The key is of minisign 2's new kind, so it takes version 2 to use it.
   Without `-x`, that calls the signature `.minisig2`, which Deckhand
   doesn't look for.

4. Check it, which should say "Signature and comment signature verified":

   ```
   minisign -Vm target\installer\deckhand_setup.exe -x target\installer\deckhand_setup.exe.minisig -p installer\minisign.pub
   ```

5. Publish a full release on GitHub, not a pre-release, tagged with the
   version, such as `v1.0.0`, with `deckhand_setup.exe` and
   `deckhand_setup.exe.minisig`. Its notes, kept in `docs/releases`, are
   what people are shown.

This isn't Windows code signing, so SmartScreen may still warn about the
setup program.

## Licence

Code from other projects keeps its own licence, see
`THIRD-PARTY-NOTICES.md`.

MIT. Alex chose MIT on 30 December 2026 so people can do whatever they want with it.
