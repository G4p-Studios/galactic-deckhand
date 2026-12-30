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
default Full, and other streamers can turn it down if they want.

## Status

Core crate built and tested, 30 December 2026. No UI and no network yet.
That is deliberate: the speech queue discipline is the heart of the
thing, and it is proven before any window exists.

## Design

Rust workspace. Planned crates:

- `deckhand-core`, this crate. Message model, filters, speech queue,
  summary scheduling, standing rules, usage tracking. No UI, no network,
  no external dependencies, standard library only. Fully unit tested.
  Timestamps are seconds since the Unix epoch supplied by the caller,
  so the logic is deterministic.
- `deckhand-youtube`, next. InnerTube live chat polling, continuation
  tokens, reconnect with backoff, dedupe by message id. Reading needs
  no sign in and uses no Data API quota.
- `deckhand` app. WxDragon tabbed window, same toolkit as Pubseed,
  inspired by the LBot layout: Main, Log, Mix, Rules, Devices, Usage.
  Unified cross-source list in the middle, display names not raw
  handles, source labelled on every line.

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
   and dedupe.
3. WxDragon tabbed window. NVDA test by Alex before calling it done.
4. Subtitles overlay page for OBS, then phone command dashboard.
5. Mastodon and AudioPub sources, filters, sound packs.
6. Summaries and voice input, one provider each, snark level setting.
7. Installer and release, same pattern as Pubseed.
8. Stream control module, and Discord, TeamTalk, Telegram via
   Galactic API, only after the above is stable.

Goal: stable enough to release around New Year's Eve 2026 and run
regular streams through January 2027, proving it live every week.

## Building

```
cargo test
```

Rust stable, no other dependencies for the core crate.

## Licence

MIT. Alex chose MIT on 30 December 2026 so people can do whatever they want with it.
