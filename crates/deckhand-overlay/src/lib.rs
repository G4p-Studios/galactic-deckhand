//! Subtitles overlay and phone command dashboard for Galactic Deckhand.
//!
//! One tiny local HTTP server, standard library only, two pages:
//!
//! - `/subtitles` is added to OBS as a browser source. It shows the
//!   current spoken line only, bold white text with a dark outline,
//!   bottom centre, the style confirmed from Liam Erven's stream on
//!   30 December 2026. Font size and placement are adjustable with
//!   query parameters, for example `/subtitles?size=64&bottom=8` or
//!   `/subtitles?size=40&top=4`. Updates are pushed to the page over
//!   server-sent events at `/events`; when a line ends the app calls
//!   [`OverlayServer::clear`] and the subtitle disappears.
//! - `/dashboard` is the phone command dashboard, like the one Liam
//!   mentioned on 30 November 2026. Big buttons: stop talking, check
//!   in, talk, stop reading chat. Pressing one posts to `/command`, and the
//!   app receives a [`DashboardCommand`] on the channel from
//!   [`OverlayServer::commands`]. The dashboard never acts on its own;
//!   the app decides what each command does.
//!
//! The server binds to loopback by default. The dashboard can stop
//! the bot and end the stream, so exposing it beyond the local
//! network is the app's explicit choice, never a default. There is
//! no authentication yet; that must land before any non-loopback use
//! is offered in the UI.
//!
//! Accessibility: the dashboard is plain HTML with real buttons and
//! a live region announcing the result of each press, so it works
//! with a phone screen reader. The subtitles page is visual only by
//! nature; the same line is spoken and logged by the app.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use deckhand_core::SpokenLine;

/// A button pressed on the phone dashboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DashboardCommand {
    StopTalking,
    CheckIn,
    Talk,
    EndStream,
}

impl DashboardCommand {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "stop" => Some(Self::StopTalking),
            "check-in" => Some(Self::CheckIn),
            "talk" => Some(Self::Talk),
            "end-stream" => Some(Self::EndStream),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::StopTalking => "stop",
            Self::CheckIn => "check-in",
            Self::Talk => "talk",
            Self::EndStream => "end-stream",
        }
    }

    /// Words for announcements and logs. Content before classification.
    pub fn label(self) -> &'static str {
        match self {
            Self::StopTalking => "Stop talking",
            Self::CheckIn => "Check in",
            Self::Talk => "Talk to Deckhand",
            Self::EndStream => "Stop reading chat",
        }
    }
}

#[derive(Debug, Default)]
struct SubtitleState {
    /// Bumped on every change so event streams know to send.
    sequence: u64,
    /// The current line, or None between lines.
    text: Option<String>,
}

struct Shared {
    state: Mutex<SubtitleState>,
    changed: Condvar,
    commands: Sender<DashboardCommand>,
}

/// The running server. Dropping it does not stop the listener thread;
/// call [`OverlayServer::shutdown`] is not provided because the app
/// runs it for the whole session. The bound address is available for
/// showing the user the OBS and dashboard URLs.
pub struct OverlayServer {
    shared: Arc<Shared>,
    command_rx: Mutex<Option<Receiver<DashboardCommand>>>,
    addr: std::net::SocketAddr,
}

impl OverlayServer {
    /// Bind and start serving on a background thread. Pass
    /// `"127.0.0.1:0"` for a free loopback port in tests, or a fixed
    /// port such as `"127.0.0.1:8765"` in the app so the OBS browser
    /// source URL stays stable between streams.
    pub fn start(bind: impl ToSocketAddrs) -> std::io::Result<Self> {
        let listener = TcpListener::bind(bind)?;
        let addr = listener.local_addr()?;
        let (command_tx, command_rx) = channel();
        let shared = Arc::new(Shared {
            state: Mutex::new(SubtitleState::default()),
            changed: Condvar::new(),
            commands: command_tx,
        });
        let thread_shared = Arc::clone(&shared);
        thread::spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => {
                        let conn_shared = Arc::clone(&thread_shared);
                        thread::spawn(move || handle_connection(stream, conn_shared));
                    }
                    Err(_) => thread::sleep(Duration::from_millis(50)),
                }
            }
        });
        Ok(Self {
            shared,
            command_rx: Mutex::new(Some(command_rx)),
            addr,
        })
    }

    pub fn addr(&self) -> std::net::SocketAddr {
        self.addr
    }

    /// URL to paste into an OBS browser source.
    pub fn subtitles_url(&self) -> String {
        format!("http://{}/subtitles", self.addr)
    }

    /// URL to open on the phone. Only reachable from the phone if the
    /// server was bound beyond loopback, which needs authentication
    /// first; see the crate docs.
    pub fn dashboard_url(&self) -> String {
        format!("http://{}/dashboard", self.addr)
    }

    /// Show a spoken line as subtitles. Called when speech starts.
    pub fn show_line(&self, line: &SpokenLine) {
        self.set_text(Some(line.text.clone()));
    }

    /// Show plain text, for announcements that are not queued lines.
    pub fn show_text(&self, text: impl Into<String>) {
        self.set_text(Some(text.into()));
    }

    /// The line ended. Subtitles clear rather than lingering.
    pub fn clear(&self) {
        self.set_text(None);
    }

    fn set_text(&self, text: Option<String>) {
        let mut state = self.shared.state.lock().unwrap();
        state.sequence += 1;
        state.text = text;
        self.shared.changed.notify_all();
    }

    pub fn current_text(&self) -> Option<String> {
        self.shared.state.lock().unwrap().text.clone()
    }

    /// Take the dashboard command receiver. Returns None if already
    /// taken; there is one app, so there is one receiver.
    pub fn commands(&self) -> Option<Receiver<DashboardCommand>> {
        self.command_rx.lock().unwrap().take()
    }
}

/// Parsed subtitle page options from the query string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubtitleOptions {
    pub font_size_px: u32,
    /// Distance from the bottom edge, percent of height.
    pub bottom_percent: u32,
    /// When set, distance from the top edge instead of the bottom.
    pub top_percent: Option<u32>,
}

impl Default for SubtitleOptions {
    fn default() -> Self {
        // Liam's style, sized for a 1080p canvas.
        Self {
            font_size_px: 48,
            bottom_percent: 6,
            top_percent: None,
        }
    }
}

impl SubtitleOptions {
    pub fn from_query(query: &str) -> Self {
        let mut options = Self::default();
        for pair in query.split('&') {
            let Some((key, value)) = pair.split_once('=') else {
                continue;
            };
            let Ok(number) = value.parse::<u32>() else {
                continue;
            };
            match key {
                "size" => options.font_size_px = number.clamp(16, 160),
                "bottom" => options.bottom_percent = number.min(90),
                "top" => options.top_percent = Some(number.min(90)),
                _ => {}
            }
        }
        options
    }
}

pub fn subtitles_page(options: SubtitleOptions) -> String {
    let placement = match options.top_percent {
        Some(top) => format!("top: {top}%;"),
        None => format!("bottom: {}%;", options.bottom_percent),
    };
    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Galactic Deckhand subtitles</title>
<style>
  html, body {{ margin: 0; height: 100%; background: transparent; overflow: hidden; }}
  #subtitle {{
    position: absolute; left: 5%; right: 5%; {placement}
    text-align: center;
    font-family: Arial, Helvetica, sans-serif;
    font-size: {size}px; font-weight: bold; line-height: 1.25;
    color: #ffffff;
    text-shadow: -2px -2px 0 #000, 2px -2px 0 #000, -2px 2px 0 #000,
      2px 2px 0 #000, 0 3px 6px rgba(0,0,0,0.8);
  }}
</style>
</head>
<body>
<div id="subtitle" aria-hidden="true"></div>
<script>
  const box = document.getElementById('subtitle');
  const events = new EventSource('/events');
  events.onmessage = (event) => {{
    const data = JSON.parse(event.data);
    box.textContent = data.text || '';
  }};
</script>
</body>
</html>
"#,
        size = options.font_size_px
    )
}

pub fn dashboard_page() -> String {
    r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Galactic Deckhand dashboard</title>
<style>
  body { font-family: sans-serif; margin: 1rem; }
  button { display: block; width: 100%; padding: 1.2rem; margin: 0.6rem 0;
           font-size: 1.3rem; border-radius: 0.6rem; }
</style>
</head>
<body>
<h1>Galactic Deckhand</h1>
<p>Command dashboard. Buttons send commands to the app on your PC.</p>
<button data-command="stop">Stop talking</button>
<button data-command="check-in">Check in</button>
<button data-command="talk">Talk to Deckhand</button>
<button data-command="end-stream">Stop reading chat</button>
<p id="result" role="status" aria-live="polite"></p>
<script>
  const result = document.getElementById('result');
  for (const button of document.querySelectorAll('button[data-command]')) {
    button.addEventListener('click', async () => {
      const name = button.dataset.command;
      try {
        const response = await fetch('/command', {
          method: 'POST',
          headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
          body: 'command=' + encodeURIComponent(name)
        });
        result.textContent = response.ok
          ? button.textContent + ' sent.'
          : button.textContent + ' failed.';
      } catch (error) {
        result.textContent = button.textContent + ' failed. Is Deckhand running?';
      }
    });
  }
</script>
</body>
</html>
"#
    .to_string()
}

/// JSON-escape a string for the event stream. Hand-rolled so the
/// crate needs no dependencies; covers quotes, backslashes and
/// control characters, which is all JSON requires here.
pub fn json_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if (ch as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", ch as u32));
            }
            ch => out.push(ch),
        }
    }
    out
}

fn event_payload(state: &SubtitleState) -> String {
    match &state.text {
        Some(text) => format!(
            "{{\"sequence\":{},\"text\":\"{}\"}}",
            state.sequence,
            json_escape(text)
        ),
        None => format!("{{\"sequence\":{},\"text\":null}}", state.sequence),
    }
}

struct Request {
    method: String,
    path: String,
    query: String,
    /// Whether another website's page sent this, going by its Origin.
    cross_site: bool,
    body: String,
}

fn read_request(stream: &TcpStream) -> Option<Request> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut first_line = String::new();
    if reader.read_line(&mut first_line).ok()? == 0 {
        return None;
    }
    let mut parts = first_line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path.to_string(), query.to_string()),
        None => (target, String::new()),
    };
    let mut content_length = 0usize;
    let mut host = String::new();
    let mut origin = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            break;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().unwrap_or(0).min(64 * 1024);
            } else if name.trim().eq_ignore_ascii_case("host") {
                host = value.trim().to_string();
            } else if name.trim().eq_ignore_ascii_case("origin") {
                origin = Some(value.trim().to_string());
            }
        }
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body).ok()?;
    }
    Some(Request {
        method,
        path,
        query,
        cross_site: origin.is_some_and(|origin| origin != format!("http://{host}")),
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

fn respond(stream: &mut TcpStream, status: &str, content_type: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\n\
         Content-Length: {}\r\nCache-Control: no-store\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn handle_connection(mut stream: TcpStream, shared: Arc<Shared>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let Some(request) = read_request(&stream) else {
        return;
    };
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/subtitles") | ("GET", "/") => {
            let options = SubtitleOptions::from_query(&request.query);
            respond(&mut stream, "200 OK", "text/html; charset=utf-8", &subtitles_page(options));
        }
        ("GET", "/dashboard") => {
            respond(&mut stream, "200 OK", "text/html; charset=utf-8", &dashboard_page());
        }
        ("GET", "/events") => serve_events(stream, shared),
        // Any page open in a browser on this PC can post to loopback, so
        // only the dashboard's own buttons may command the bot.
        ("POST", "/command") if request.cross_site => respond(
            &mut stream,
            "403 Forbidden",
            "text/plain; charset=utf-8",
            "Commands only work from the Deckhand dashboard.",
        ),
        ("POST", "/command") => {
            let name = request
                .body
                .split('&')
                .find_map(|pair| pair.strip_prefix("command="))
                .unwrap_or("");
            match DashboardCommand::from_name(name) {
                Some(command) => {
                    let _ = shared.commands.send(command);
                    respond(&mut stream, "200 OK", "text/plain; charset=utf-8", command.label());
                }
                None => respond(
                    &mut stream,
                    "400 Bad Request",
                    "text/plain; charset=utf-8",
                    "Unknown command.",
                ),
            }
        }
        ("GET", "/health") => {
            respond(&mut stream, "200 OK", "text/plain; charset=utf-8", "Galactic Deckhand overlay running.");
        }
        _ => respond(&mut stream, "404 Not Found", "text/plain; charset=utf-8", "Not found."),
    }
}

/// Server-sent events: send the current subtitle immediately, then
/// every change, with a comment heartbeat so OBS and proxies do not
/// drop the idle connection.
fn serve_events(mut stream: TcpStream, shared: Arc<Shared>) {
    let _ = stream.set_read_timeout(None);
    let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                   Cache-Control: no-store\r\nConnection: keep-alive\r\n\r\n";
    if stream.write_all(headers.as_bytes()).is_err() {
        return;
    }
    let mut sent_sequence = u64::MAX;
    loop {
        let payload = {
            let state = shared.state.lock().unwrap();
            if state.sequence == sent_sequence {
                let (state, timeout) = shared
                    .changed
                    .wait_timeout(state, Duration::from_secs(15))
                    .unwrap();
                if timeout.timed_out() && state.sequence == sent_sequence {
                    None
                } else {
                    sent_sequence = state.sequence;
                    Some(event_payload(&state))
                }
            } else {
                sent_sequence = state.sequence;
                Some(event_payload(&state))
            }
        };
        let frame = match payload {
            Some(payload) => format!("data: {payload}\n\n"),
            None => ": heartbeat\n\n".to_string(),
        };
        if stream.write_all(frame.as_bytes()).is_err() || stream.flush().is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deckhand_core::{Message, MessageKind, Source};

    fn read_until(stream: &mut TcpStream, needle: &str) -> String {
        let mut collected = String::new();
        let mut buffer = [0u8; 512];
        while !collected.contains(needle) {
            let read = stream.read(&mut buffer).unwrap();
            assert!(read > 0, "stream closed waiting for {needle:?}: {collected}");
            collected.push_str(&String::from_utf8_lossy(&buffer[..read]));
        }
        collected
    }

    fn get(addr: std::net::SocketAddr, path: &str) -> String {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .write_all(format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes())
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    }

    #[test]
    fn options_default_to_liam_style_and_clamp() {
        let options = SubtitleOptions::from_query("");
        assert_eq!(options.font_size_px, 48);
        assert_eq!(options.bottom_percent, 6);
        let options = SubtitleOptions::from_query("size=999&top=4&junk=x");
        assert_eq!(options.font_size_px, 160);
        assert_eq!(options.top_percent, Some(4));
        let page = subtitles_page(options);
        assert!(page.contains("font-size: 160px"));
        assert!(page.contains("top: 4%"));
        assert!(page.contains("text-shadow"));
    }

    #[test]
    fn dashboard_has_real_buttons_and_live_region() {
        let page = dashboard_page();
        for name in ["stop", "check-in", "talk", "end-stream"] {
            assert!(page.contains(&format!("data-command=\"{name}\"")), "{name}");
        }
        assert!(page.contains("aria-live=\"polite\""));
    }

    #[test]
    fn json_escape_covers_quotes_and_controls() {
        assert_eq!(json_escape("say \"hi\"\n\\"), "say \\\"hi\\\"\\n\\\\");
    }

    #[test]
    fn serves_pages_and_receives_dashboard_commands() {
        let server = OverlayServer::start("127.0.0.1:0").unwrap();
        let addr = server.addr();
        assert!(get(addr, "/subtitles?size=64").contains("font-size: 64px"));
        assert!(get(addr, "/dashboard").contains("Stop talking"));
        assert!(get(addr, "/health").contains("200 OK"));
        assert!(get(addr, "/nope").contains("404"));

        let commands = server.commands().unwrap();
        assert!(server.commands().is_none());
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .write_all(
                b"POST /command HTTP/1.1\r\nHost: localhost\r\n\
                  Content-Type: application/x-www-form-urlencoded\r\n\
                  Content-Length: 12\r\n\r\ncommand=stop",
            )
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(response.contains("200 OK"), "{response}");
        assert_eq!(
            commands.recv_timeout(Duration::from_secs(2)).unwrap(),
            DashboardCommand::StopTalking
        );
    }

    #[test]
    fn commands_from_another_website_are_refused() {
        let server = OverlayServer::start("127.0.0.1:0").unwrap();
        let commands = server.commands().unwrap();
        let post = |origin: String| {
            let mut stream = TcpStream::connect(server.addr()).unwrap();
            let request = format!(
                "POST /command HTTP/1.1\r\nHost: {}\r\nOrigin: {origin}\r\n\
                 Content-Length: 18\r\n\r\ncommand=end-stream",
                server.addr()
            );
            stream.write_all(request.as_bytes()).unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).unwrap();
            response
        };
        assert!(post("https://example.com".to_string()).contains("403"));
        assert!(commands.try_recv().is_err());
        assert!(post(format!("http://{}", server.addr())).contains("200 OK"));
        assert_eq!(
            commands.recv_timeout(Duration::from_secs(2)).unwrap(),
            DashboardCommand::EndStream
        );
    }

    #[test]
    fn events_push_current_line_then_clear() {
        let server = OverlayServer::start("127.0.0.1:0").unwrap();
        let message = Message::new(
            "1",
            Source::YouTube,
            "George Wu",
            "hello stream",
            MessageKind::Chat,
            0,
        );
        server.show_line(&SpokenLine::from_message(&message, 0));

        let mut stream = TcpStream::connect(server.addr()).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream
            .write_all(b"GET /events HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let first = read_until(&mut stream, "George Wu on YouTube: hello stream");
        assert!(first.contains("text/event-stream"), "{first}");

        server.clear();
        assert_eq!(server.current_text(), None);
        let second = read_until(&mut stream, "\"text\":null");
        assert!(second.contains("\"text\":null"), "{second}");
    }
}
