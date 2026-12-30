//! Read a real live chat for a few seconds.
//!
//! Usage: cargo run -p deckhand-youtube --example live_chat -- VIDEO_URL [SECONDS]

use deckhand_youtube::{ChatEvent, ConnectOptions, YouTubeChat};
use std::time::{Duration, Instant};

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(input) = args.next() else {
        eprintln!("usage: live_chat VIDEO_URL_OR_ID [SECONDS]");
        std::process::exit(2);
    };
    let seconds: u64 = args
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(30);

    let options = ConnectOptions {
        include_initial_messages: true,
        ..ConnectOptions::default()
    };
    let (mut chat, initial) = match YouTubeChat::connect(&input, options) {
        Ok(connected) => connected,
        Err(error) => {
            eprintln!("could not connect: {error}");
            std::process::exit(1);
        }
    };
    println!("connected to video {}", chat.video_id());

    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut count = 0usize;
    let mut show = |event: ChatEvent| {
        count += 1;
        match event {
            ChatEvent::Message(message) => println!("[{:?}] {}", message.kind, message.spoken_text()),
            other => println!("{other:?}"),
        }
    };
    for event in initial {
        show(event);
    }
    chat.run(|| Instant::now() >= deadline, show);
    println!("done, {count} events");
}
