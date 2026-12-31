//! Galactic Deckhand console demo.
//!
//! Usage:
//!   deckhand-cli YOUTUBE_URL [--seconds N] [--port N]
//!                [--snark off|mild|full] [--fake-provider] [--tts]
//!                [--sounds FOLDER] [--rule TEXT]...
//!   deckhand-cli --demo [--fake-provider] [--seconds N]
//!
//! Runs YouTube live chat into the speech queue, prints every spoken
//! line in words, names the sound that would play instead of playing
//! it, and serves the subtitles overlay for OBS. Type commands on
//! standard input while it runs:
//!
//!   check-in          summarise missed messages
//!   ask QUESTION      ask the bot, with recent chat as context
//!   stop              stop talking and clear the queue
//!   usage             print usage lines
//!   quit              end the demo
//!
//! The phone dashboard buttons do the same jobs: stop, check in,
//! talk (prints that voice input is not built yet), end stream.
//!
//! Provider configuration comes from environment variables in this
//! demo only: DECKHAND_API_KEY, DECKHAND_BASE_URL, DECKHAND_MODEL,
//! DECKHAND_TTS_MODEL, DECKHAND_TTS_VOICE. The real app reads keys
//! from Windows Credential Manager, never a config file; see
//! docs/config.md. Without a key, check-in and ask say so plainly
//! and keep the missed messages. --fake-provider runs the whole
//! flow offline with no key and no bill. --tts additionally calls
//! the speech provider for each line and reports the audio size in
//! words; nothing is played.

use std::io::BufRead;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use deckhand_cli::{demo_messages, Pipeline};
use deckhand_core::SnarkLevel;
use deckhand_overlay::{Access, DashboardCommand, OverlayServer};
use deckhand_providers::{
    ApiKey, BrainProvider, FakeBrain, FakeTts, OpenAiCompatible, OpenAiConfig, TtsProvider,
};
use deckhand_sounds::SoundPack;
use deckhand_youtube::{ChatEvent, ConnectOptions, YouTubeChat};

#[derive(Debug)]
struct Args {
    url: Option<String>,
    demo: bool,
    seconds: Option<u64>,
    port: u16,
    snark: SnarkLevel,
    fake_provider: bool,
    tts: bool,
    sounds: Option<String>,
    rules: Vec<String>,
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut parsed = Args {
        url: None,
        demo: false,
        seconds: None,
        port: 8765,
        snark: SnarkLevel::Full,
        fake_provider: false,
        tts: false,
        sounds: None,
        rules: Vec::new(),
    };
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--demo" => parsed.demo = true,
            "--fake-provider" => parsed.fake_provider = true,
            "--tts" => parsed.tts = true,
            "--seconds" => {
                let value = iter.next().ok_or("--seconds needs a number")?;
                parsed.seconds = Some(
                    value
                        .parse()
                        .map_err(|_| format!("--seconds needs a number, got {value}"))?,
                );
            }
            "--port" => {
                let value = iter.next().ok_or("--port needs a number")?;
                parsed.port = value
                    .parse()
                    .map_err(|_| format!("--port needs a number, got {value}"))?;
            }
            "--snark" => {
                let value = iter.next().ok_or("--snark needs off, mild or full")?;
                parsed.snark = match value.to_lowercase().as_str() {
                    "off" => SnarkLevel::Off,
                    "mild" => SnarkLevel::Mild,
                    "full" => SnarkLevel::Full,
                    other => return Err(format!("--snark needs off, mild or full, got {other}")),
                };
            }
            "--sounds" => {
                parsed.sounds = Some(iter.next().ok_or("--sounds needs a folder")?.clone());
            }
            "--rule" => {
                parsed
                    .rules
                    .push(iter.next().ok_or("--rule needs the rule text")?.clone());
            }
            "--help" | "-h" => return Err(usage()),
            other if other.starts_with("--") => {
                return Err(format!("unknown option {other}\n{}", usage()));
            }
            other => {
                if parsed.url.is_some() {
                    return Err(format!("only one YouTube URL at a time\n{}", usage()));
                }
                parsed.url = Some(other.to_string());
            }
        }
    }
    if !parsed.demo && parsed.url.is_none() {
        return Err(format!(
            "give a YouTube live stream URL, or --demo for the offline demo\n{}",
            usage()
        ));
    }
    Ok(parsed)
}

fn usage() -> String {
    "usage: deckhand-cli YOUTUBE_URL [--seconds N] [--port N] \
     [--snark off|mild|full] [--fake-provider] [--tts] \
     [--sounds FOLDER] [--rule TEXT]...\n       \
     deckhand-cli --demo [--fake-provider] [--seconds N]"
        .to_string()
}

enum Input {
    Chat(ChatEvent),
    Command(String),
    ChatEnded,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Provider from the environment, or the fake, or nothing. Returns
/// the brain and voice as trait objects plus a description in words.
/// The key is read here and handed over in memory; it is never
/// printed and never written anywhere.
fn providers_from_env(
    fake: bool,
) -> (
    Option<Box<dyn BrainProvider>>,
    Option<Box<dyn TtsProvider>>,
    String,
) {
    if fake {
        return (
            Some(Box::new(FakeBrain::default())),
            Some(Box::new(FakeTts::default())),
            "Fake provider, offline. No key, no bill.".to_string(),
        );
    }
    let key = std::env::var("DECKHAND_API_KEY").unwrap_or_default();
    if key.trim().is_empty() {
        return (
            None,
            None,
            "No provider configured. Check in and ask will say so plainly. \
             Set DECKHAND_API_KEY to enable them, or use --fake-provider."
                .to_string(),
        );
    }
    let mut config = OpenAiConfig {
        api_key: ApiKey::new(key),
        ..OpenAiConfig::default()
    };
    if let Ok(value) = std::env::var("DECKHAND_BASE_URL") {
        config.base_url = value;
    }
    if let Ok(value) = std::env::var("DECKHAND_MODEL") {
        config.model = value;
    }
    if let Ok(value) = std::env::var("DECKHAND_TTS_MODEL") {
        config.tts_model = value;
    }
    if let Ok(value) = std::env::var("DECKHAND_TTS_VOICE") {
        config.tts_voice = value;
    }
    let description = format!(
        "OpenAI compatible provider at {}, model {}, voice {}.",
        config.base_url, config.model, config.tts_voice
    );
    // One endpoint serves as both brain and voice; two instances so
    // each trait object owns its own HTTP agent.
    (
        Some(Box::new(OpenAiCompatible::new(config.clone()))),
        Some(Box::new(OpenAiCompatible::new(config))),
        description,
    )
}

fn print_lines(lines: &[String]) {
    for line in lines {
        println!("{line}");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&args) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };

    let sound_pack = match &args.sounds {
        Some(folder) => SoundPack::new(folder.clone()),
        None => SoundPack::default_pack(),
    };
    println!("{}", sound_pack.describe());

    let started = Access::new().and_then(|access| {
        let code = access.code();
        OverlayServer::start(("127.0.0.1", args.port), access).map(|server| (server, code))
    });
    let (overlay, code) = match started {
        Ok(server) => server,
        Err(error) => {
            eprintln!(
                "could not start subtitles overlay on port {}: {error}. \
                 Try --port with a free port.",
                args.port
            );
            std::process::exit(1);
        }
    };
    println!("Subtitles overlay for OBS: {}", overlay.subtitles_url());
    println!("Phone dashboard: {}, sign-in code {code}", overlay.dashboard_url());
    let dashboard_rx = overlay.commands();

    let (mut brain, mut voice, provider_description) = providers_from_env(args.fake_provider);
    println!("{provider_description}");
    println!("Snark level: {}.", args.snark.label());

    let mut pipeline = Pipeline::new(sound_pack);
    pipeline.persona.snark = args.snark;
    for rule in &args.rules {
        pipeline.rules.add(rule.clone());
    }
    println!("{}", pipeline.rules.describe());
    println!("Commands: check-in, ask QUESTION, stop, usage, quit.");

    let (tx, rx): (Sender<Input>, Receiver<Input>) = channel();

    // Standard input commands on their own thread.
    {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                match line {
                    Ok(line) => {
                        if tx.send(Input::Command(line)).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
    }

    if args.demo {
        println!("Offline demo: synthetic chat, no network.");
        for message in demo_messages(now_secs()) {
            print_lines(&pipeline.ingest(message, now_secs()));
        }
    } else if let Some(url) = &args.url {
        let options = ConnectOptions::default();
        match YouTubeChat::connect(url, options) {
            Ok((mut chat, initial)) => {
                println!("Connected to YouTube live chat, video {}.", chat.video_id());
                for event in initial {
                    let _ = tx.send(Input::Chat(event));
                }
                let tx = tx.clone();
                std::thread::spawn(move || {
                    chat.run(
                        || false,
                        |event| {
                            let _ = tx.send(Input::Chat(event));
                        },
                    );
                    let _ = tx.send(Input::ChatEnded);
                });
            }
            Err(error) => {
                eprintln!("could not connect to YouTube live chat: {error}");
                std::process::exit(1);
            }
        }
    }

    let deadline = args
        .seconds
        .map(|seconds| Instant::now() + Duration::from_secs(seconds));
    // Simulated speech: a line stays current, and subtitled, for a
    // moment scaled by its length, then the next line speaks. The
    // real app replaces this with actual text to speech playback.
    let mut speaking_until: Option<Instant> = None;
    let mut running = true;

    while running {
        if let Some(deadline) = deadline {
            if Instant::now() >= deadline {
                println!("Time limit reached. Ending demo.");
                break;
            }
        }

        // Dashboard buttons.
        if let Some(rx) = &dashboard_rx {
            while let Ok(command) = rx.try_recv() {
                println!("Dashboard: {}.", command.label());
                match command {
                    DashboardCommand::StopTalking => {
                        print_lines(&pipeline.stop_talking());
                        overlay.clear();
                        speaking_until = None;
                    }
                    DashboardCommand::CheckIn => {
                        print_lines(&pipeline.check_in(
                            brain.as_deref_mut(),
                            now_secs(),
                        ));
                    }
                    DashboardCommand::Talk => {
                        println!(
                            "Talk to Deckhand: voice input is not built yet. \
                             Type ask QUESTION instead."
                        );
                    }
                    DashboardCommand::EndStream => {
                        println!("End stream pressed. Ending demo.");
                        running = false;
                    }
                }
            }
        }

        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Input::Chat(event)) => match event {
                ChatEvent::Message(message) => {
                    print_lines(&pipeline.ingest(message, now_secs()));
                }
                ChatEvent::MessageDeleted { message_id, reason } => {
                    println!(
                        "Message {message_id} deleted{}.",
                        reason.map(|r| format!(": {r}")).unwrap_or_default()
                    );
                }
                ChatEvent::AuthorMessagesDeleted { channel_id, reason } => {
                    println!(
                        "All messages by {channel_id} deleted{}.",
                        reason.map(|r| format!(": {r}")).unwrap_or_default()
                    );
                }
                ChatEvent::ConnectionProblem { message, retry_in } => {
                    println!(
                        "YouTube connection problem: {message}. Retrying in {} seconds.",
                        retry_in.as_secs()
                    );
                }
                ChatEvent::Ended => {
                    println!("YouTube live chat ended.");
                }
            },
            Ok(Input::ChatEnded) => {
                println!("YouTube chat poller finished.");
            }
            Ok(Input::Command(line)) => {
                let line = line.trim().to_string();
                if line.is_empty() {
                    continue;
                }
                let (command, rest) = match line.split_once(char::is_whitespace) {
                    Some((command, rest)) => (command.to_lowercase(), rest.trim().to_string()),
                    None => (line.to_lowercase(), String::new()),
                };
                match command.as_str() {
                    "check-in" | "checkin" | "check" => {
                        print_lines(&pipeline.check_in(brain.as_deref_mut(), now_secs()));
                    }
                    "ask" => {
                        if rest.is_empty() {
                            println!("Ask needs a question: ask QUESTION.");
                        } else {
                            print_lines(&pipeline.ask(
                                brain.as_deref_mut(),
                                &rest,
                                now_secs(),
                            ));
                        }
                    }
                    "stop" => {
                        print_lines(&pipeline.stop_talking());
                        overlay.clear();
                        speaking_until = None;
                    }
                    "usage" => print_lines(&pipeline.usage_lines()),
                    "quit" | "exit" => {
                        println!("Quitting.");
                        running = false;
                    }
                    other => {
                        println!(
                            "Unknown command {other}. Commands: check-in, ask QUESTION, stop, usage, quit."
                        );
                    }
                }
            }
            Err(_) => {}
        }

        // Speak the next line when the current one has had its moment.
        let idle = speaking_until.map(|until| Instant::now() >= until).unwrap_or(true);
        if idle {
            if speaking_until.is_some() {
                pipeline.finish_speaking();
                overlay.clear();
                speaking_until = None;
            }
            if let Some((line, announcements)) = pipeline.speak_next() {
                print_lines(&announcements);
                overlay.show_line(&line);
                if args.tts {
                    if let Some(voice) = voice.as_deref_mut() {
                        print_lines(&pipeline.synthesise_line(voice, &line));
                    } else {
                        println!("Text to speech requested but no provider configured.");
                    }
                }
                // About 15 characters a second of speech, minimum a
                // second, so subtitles are readable in the demo.
                let millis = (line.text.chars().count() as u64 * 66).max(1000);
                speaking_until = Some(Instant::now() + Duration::from_millis(millis));
            } else if args.demo && deadline.is_none() {
                // Demo with no time limit ends once everything has
                // been spoken and a check-in has had its chance via
                // stdin EOF is not detectable here, so keep waiting
                // for commands; quit ends it. Nothing to do.
            }
        }
    }

    print_lines(&pipeline.usage_lines());
    println!("Deckhand console demo finished.");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_url_and_options() {
        let parsed = parse_args(&args(&[
            "https://www.youtube.com/live/abcdefghijk",
            "--seconds",
            "30",
            "--snark",
            "mild",
            "--fake-provider",
            "--rule",
            "No spoilers",
        ]))
        .unwrap();
        assert_eq!(parsed.url.as_deref(), Some("https://www.youtube.com/live/abcdefghijk"));
        assert_eq!(parsed.seconds, Some(30));
        assert_eq!(parsed.snark, SnarkLevel::Mild);
        assert!(parsed.fake_provider);
        assert_eq!(parsed.rules, ["No spoilers"]);
        assert_eq!(parsed.port, 8765);
    }

    #[test]
    fn demo_needs_no_url_and_snark_defaults_full() {
        let parsed = parse_args(&args(&["--demo"])).unwrap();
        assert!(parsed.demo);
        assert_eq!(parsed.snark, SnarkLevel::Full);
    }

    #[test]
    fn missing_url_is_a_plain_error() {
        let error = parse_args(&args(&[])).unwrap_err();
        assert!(error.contains("give a YouTube live stream URL"));
    }

    #[test]
    fn bad_snark_and_unknown_option_are_plain_errors() {
        assert!(parse_args(&args(&["--demo", "--snark", "spicy"]))
            .unwrap_err()
            .contains("off, mild or full"));
        assert!(parse_args(&args(&["--demo", "--warp"]))
            .unwrap_err()
            .contains("unknown option"));
    }
}
