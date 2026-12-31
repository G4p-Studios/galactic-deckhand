//! What the bot is told, and tidying what it says so it can be spoken.
//!
//! The job comes first and the personality last. The other way round, the
//! bot performs and forgets to say what happened, small models especially.
//! They also follow an example far better than a description, so a summary
//! comes with one, as an earlier turn of the conversation.

use std::collections::HashMap;

use deckhand_core::{Message, Persona, SnarkLevel, StandingRules};

use crate::Purpose;

/// Someone's turn in the conversation: "user" or "assistant".
pub type Turn = (&'static str, String);

const EXAMPLE_CHAT: &str = "Priya: hiya\n\
    Tom: anyone else having a power cut\n\
    Lena: yes!! whole street is out here\n\
    Tom: same, been two hours\n\
    Priya: is the stream still going to be on Friday?\n\
    Omar: my cat just sat on the router lol\n\
    Lena: we've got candles out";
const EXAMPLE_SUMMARY: &str = "Priya wants to know if Friday's stream is still on. Tom and Lena \
    are both sitting through a power cut, two hours and counting for Tom, and Omar's cat sat on \
    the router.";
const EXAMPLE_REMARK: &str = " Frankly, the cat is doing more networking than the rest of you.";

/// The system prompt every brain call carries: who the bot is, the job, how
/// to speak, the snark level and the streamer's standing rules.
pub fn system_prompt(purpose: Purpose, persona: &Persona, rules: &StandingRules) -> String {
    let name = &persona.name;
    let mut prompt = format!(
        "You are {name}, the assistant on a live stream. When anyone says {name}, they mean you. "
    );
    prompt.push_str(match purpose {
        Purpose::Summary => {
            "The streamer was busy and missed some chat. Tell them the gist, so they can join \
             back in.\n\n\
             Rules:\n\
             - Summarise, don't read it back. Merge related messages into one sentence about the \
             topic, and say who was involved.\n\
             - At most three sentences, and at most 50 words.\n\
             - If someone asked the streamer something that nobody answered, say that first, \
             with who asked.\n\
             - Skip greetings, laughter and small talk, unless that's all there is.\n"
        }
        Purpose::Answer => {
            "The streamer is asking you something, live on air.\n\n\
             Rules:\n\
             - Answer the question, straight away, in one to three short sentences.\n\
             - If it's about what was said in chat, answer from the chat below, with who said \
             it. If the chat doesn't say, tell them so.\n"
        }
    });
    prompt.push_str(
        "- Only say what you know. Never guess what people feel or mean, and never make up \
         what they said. Quote people exactly or not at all.\n\
         - Call people by name, and never he or she.\n\
         - This is spoken aloud, so use plain sentences only: no lists, headings, asterisks, \
         emoji or stage directions. Don't introduce what you're about to say.",
    );
    if persona.snark == SnarkLevel::Off {
        prompt.push_str(&format!("\n- {}", persona.snark.prompt_instruction()));
    } else {
        prompt.push_str(&format!(
            "\n- Then, if it fits, end with one short, funny remark of your own. It never \
             replaces the facts or changes them. Your style for it: {}",
            persona.snark.prompt_instruction()
        ));
    }
    let rules_block = rules.prompt_block();
    if !rules_block.is_empty() {
        prompt.push_str("\n\n");
        prompt.push_str(&rules_block);
        prompt.push_str("\nStanding rules override everything above when they conflict.");
    }
    prompt
}

/// The conversation that asks for a summary.
pub fn summary_turns(messages: &[Message], persona: &Persona) -> Vec<Turn> {
    let mut example = EXAMPLE_SUMMARY.to_string();
    if persona.snark != SnarkLevel::Off {
        example.push_str(EXAMPLE_REMARK);
    }
    let missed = "Chat the streamer missed, oldest first:";
    vec![
        ("user", format!("{missed}\n{EXAMPLE_CHAT}")),
        ("assistant", example),
        (
            "user",
            format!(
                "That's done, so forget those people. {missed}\n{}",
                transcript(messages)
            ),
        ),
    ]
}

/// The conversation that asks a question, with recent chat as context.
pub fn answer_turns(question: &str, recent: &[Message]) -> Vec<Turn> {
    let prompt = if recent.is_empty() {
        format!("Nobody has said anything in chat lately.\n\nThe streamer asks: {question}")
    } else {
        format!(
            "Recent chat, oldest first:\n{}\n\nThe streamer asks: {question}",
            transcript(recent)
        )
    };
    vec![("user", prompt)]
}

/// Chat as a script, one line for each message. Where it was said is only
/// mentioned if there are several places.
fn transcript(messages: &[Message]) -> String {
    let names = names(messages);
    let several = messages.iter().any(|message| message.source != messages[0].source);
    let lines: Vec<String> = messages
        .iter()
        .map(|message| {
            let name = &names[message.author.as_str()];
            if several {
                format!("{name}, on {}: {}", message.source.label(), message.text)
            } else {
                format!("{name}: {}", message.text)
            }
        })
        .collect();
    lines.join("\n")
}

/// Names as they'd be said, by author. Two people who'd end up with the same
/// one both keep their own in full.
fn names(messages: &[Message]) -> HashMap<&str, String> {
    let mut names: HashMap<&str, String> = messages
        .iter()
        .map(|message| (message.author.as_str(), sayable_name(&message.author)))
        .collect();
    let mut uses: HashMap<String, usize> = HashMap::new();
    for name in names.values() {
        *uses.entry(name.to_lowercase()).or_default() += 1;
    }
    for (author, name) in &mut names {
        if uses[&name.to_lowercase()] > 1 {
            *name = (*author).to_string();
        }
    }
    names
}

/// Takes the parts nobody would say out of a YouTube handle: the @, the
/// random ending YouTube adds such as "-f8w", and numbers after a name.
fn sayable_name(author: &str) -> String {
    let Some(handle) = author.strip_prefix('@') else {
        return author.to_string();
    };
    let without_ending = handle.rsplit_once('-').filter(|(_, ending)| {
        (3..=5).contains(&ending.len())
            && ending.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
            && ending.chars().any(|c| c.is_ascii_digit())
    });
    let name = without_ending.map_or(handle, |(name, _)| name);
    let name = name.trim_end_matches(|c: char| c.is_ascii_digit());
    let name = name.replace(['_', '-', '.'], " ").trim().to_string();
    if name.is_empty() { handle.to_string() } else { name }
}

/// Takes out what a voice would trip over: Markdown, emoji, and stage
/// directions such as "*rolls eyes*". Models are told not to, and do.
pub fn speakable(text: &str) -> String {
    let mut out = String::new();
    // Bold is only emphasis, so its words stay.
    let text = text.replace("**", "").replace(['`', '#'], "");
    let mut parts = text.split('*').peekable();
    let mut inside = false;
    while let Some(part) = parts.next() {
        let closed = parts.peek().is_some();
        // Several words between two asterisks on one line are a direction.
        let direction = inside
            && closed
            && part.contains(' ')
            && !part.starts_with(' ')
            && !part.contains('\n');
        if !direction {
            out.push_str(part);
        }
        inside = !inside || !closed;
    }
    let words: Vec<String> = out
        .lines()
        .map(|line| line.trim().trim_start_matches(['-', '•']).trim())
        .flat_map(str::split_whitespace)
        .map(|word| word.chars().filter(|c| !is_emoji(*c)).collect())
        .filter(|word: &String| !word.is_empty())
        .collect();
    let spoken = words.join(" ");
    // The whole thing in quotation marks, as if it were a line in a play.
    let whole = |open: char, close: char| {
        spoken
            .strip_prefix(open)
            .and_then(|rest| rest.strip_suffix(close))
            .filter(|rest| !rest.contains([open, close]))
            .map(str::to_string)
    };
    whole('"', '"').or_else(|| whole('“', '”')).unwrap_or(spoken)
}

fn is_emoji(c: char) -> bool {
    matches!(c as u32,
        0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0x2B00..=0x2BFF | 0xFE00..=0xFE0F | 0x200D | 0x20E3)
}

#[cfg(test)]
mod tests {
    use super::*;
    use deckhand_core::{MessageKind, Source};

    fn said(source: Source, author: &str, text: &str) -> Message {
        Message::new(format!("{author}{text}"), source, author, text, MessageKind::Chat, 0)
    }

    fn persona(snark: SnarkLevel) -> Persona {
        Persona { name: "Sample".into(), snark }
    }

    #[test]
    fn the_job_comes_before_the_personality() {
        let mut rules = StandingRules::new();
        rules.add("No spoilers");
        let prompt = system_prompt(Purpose::Summary, &persona(SnarkLevel::Full), &rules);
        assert!(prompt.starts_with("You are Sample, "), "{prompt}");
        assert!(!prompt.contains("Deckhand"), "{prompt}");
        let place = |words: &str| prompt.find(words).unwrap_or_else(|| panic!("no {words}"));
        assert!(place("Summarise") < place("Quote people exactly or not at all"));
        assert!(place("Quote people exactly") < place("snarky"));
        assert!(place("snarky") < place("- No spoilers"));
        assert!(prompt.contains("Standing rules override"));

        let none = StandingRules::new();
        let quiet = system_prompt(Purpose::Answer, &persona(SnarkLevel::Off), &none);
        assert!(quiet.contains("No jokes") && !quiet.contains("remark"));
        assert!(!quiet.contains("Standing rules"));
    }

    #[test]
    fn a_summary_is_asked_for_with_an_example_first() {
        let chat = [said(Source::YouTube, "@george_w", "hello")];
        let turns = summary_turns(&chat, &persona(SnarkLevel::Full));
        assert_eq!(turns.iter().map(|t| t.0).collect::<Vec<_>>(), ["user", "assistant", "user"]);
        assert!(turns[1].1.ends_with("the rest of you."));
        assert!(turns[2].1.ends_with("\ngeorge w: hello"), "{}", turns[2].1);
        let quiet = summary_turns(&chat, &persona(SnarkLevel::Off));
        assert!(quiet[1].1.ends_with("the router."), "no jokes in the example either");
    }

    #[test]
    fn a_question_comes_with_recent_chat() {
        let chat = [said(Source::YouTube, "George", "what game is this")];
        let asked = &answer_turns("what did George ask", &chat)[0].1;
        assert!(asked.contains("George: what game is this"));
        assert!(asked.ends_with("The streamer asks: what did George ask"));
        assert!(answer_turns("hello?", &[])[0].1.contains("Nobody has said anything"));
    }

    #[test]
    fn places_are_named_when_there_are_several() {
        let chat = [said(Source::YouTube, "A", "hi"), said(Source::Mastodon, "B", "yo")];
        assert_eq!(transcript(&chat), "A, on YouTube: hi\nB, on Mastodon: yo");
        assert_eq!(transcript(&chat[..1]), "A: hi");
    }

    #[test]
    fn names_are_ones_people_would_say() {
        for (handle, name) in [
            ("@SomeOne-f8w", "SomeOne"),
            ("@some_one875", "some one"),
            ("@blind-droid-lover", "blind droid lover"),
            ("@1234", "1234"),
            ("Alex Chapman 2", "Alex Chapman 2"),
        ] {
            assert_eq!(sayable_name(handle), name, "{handle}");
        }
        let chat = [said(Source::YouTube, "@sam12", "a"), said(Source::YouTube, "@sam34", "b")];
        assert_eq!(transcript(&chat), "@sam12: a\n@sam34: b", "two people, not one");
    }

    #[test]
    fn what_a_voice_would_trip_over_is_taken_out() {
        for (written, spoken) in [
            ("Let me *adjusts headset* see. 🧐", "Let me see."),
            ("*   **Tom:** Back!\n*   **Lena:** Hi", "Tom: Back! Lena: Hi"),
            ("- One\n- Two", "One Two"),
            ("It *might* be 5 * 3.", "It might be 5 3."),
            ("“All of it, quoted.”", "All of it, quoted."),
            ("\"Hi\" and \"bye\"", "\"Hi\" and \"bye\""),
            ("Plain, with café and don’t.", "Plain, with café and don’t."),
        ] {
            assert_eq!(speakable(written), spoken);
        }
    }
}
