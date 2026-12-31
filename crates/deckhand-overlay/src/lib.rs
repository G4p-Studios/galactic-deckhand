//! Subtitles overlay and phone command dashboard for Galactic Deckhand.
//!
//! One tiny local HTTP server, two pages:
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
//! The dashboard needs signing in to, with a code the app shows, even
//! on this PC: see [`Access`]. A phone stays signed in until the code is
//! changed. After a few wrong codes nobody can try for a minute.
//!
//! Binding beyond loopback is the app's explicit choice, never a
//! default. Other devices then get the dashboard and nothing else; the
//! subtitles stay on this PC. There is no encryption, so it's for a
//! network the streamer trusts.
//!
//! Accessibility: the dashboard is plain HTML with real buttons and
//! a live region announcing the result of each press, so it works
//! with a phone screen reader. The subtitles page is visual only by
//! nature; the same line is spoken and logged by the app.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use deckhand_core::{Persona, SpokenLine};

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

/// Wrong codes allowed before a wait.
const TRIES: u32 = 5;
const WAIT_AFTER_TRIES: Duration = Duration::from_secs(60);

/// What it takes to use the dashboard: a code to type in once, and the
/// token a browser then keeps in a cookie. The app saves both, so phones
/// stay signed in when Deckhand restarts. New ones sign everyone out.
#[derive(Clone, PartialEq, Eq)]
pub struct Access {
    code: String,
    token: String,
}

impl std::fmt::Debug for Access {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Access(redacted)")
    }
}

impl Access {
    /// A new random code, of eight digits, and token.
    pub fn new() -> std::io::Result<Self> {
        let mut random = [0u8; 40];
        getrandom::fill(&mut random).map_err(|e| std::io::Error::other(e.to_string()))?;
        let (number, token) = random.split_at(8);
        let number = u64::from_le_bytes(number.try_into().expect("eight bytes"));
        Ok(Self {
            code: format!("{:08}", number % 100_000_000),
            token: token.iter().map(|byte| format!("{byte:02x}")).collect(),
        })
    }

    /// The code in two halves, which is easier to listen to and type.
    pub fn code(&self) -> String {
        format!("{} {}", &self.code[..4], &self.code[4..])
    }

    /// For the app to keep somewhere safe.
    pub fn to_secret(&self) -> String {
        format!("{}:{}", self.code, self.token)
    }

    pub fn from_secret(secret: &str) -> Option<Self> {
        let (code, token) = secret.split_once(':')?;
        let whole = code.len() == 8
            && code.bytes().all(|byte| byte.is_ascii_digit())
            && token.len() == 64
            && token.bytes().all(|byte| byte.is_ascii_hexdigit());
        whole.then(|| Self { code: code.to_string(), token: token.to_string() })
    }
}

/// Compares without giving away, by how long it takes, how much matched.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |found, (a, b)| found | (a ^ b)) == 0
}

struct Door {
    access: Access,
    wrong: u32,
    shut_until: Option<Instant>,
}

enum Entry {
    /// The token to keep.
    Welcome(String),
    Wrong,
    /// Too many wrong codes.
    Shut,
}

impl Door {
    fn try_code(&mut self, typed: &str, now: Instant) -> Entry {
        if self.shut_until.is_some_and(|until| now < until) {
            return Entry::Shut;
        }
        self.shut_until = None;
        let typed: String = typed.chars().filter(char::is_ascii_digit).collect();
        if same(&typed, &self.access.code) {
            self.wrong = 0;
            return Entry::Welcome(self.access.token.clone());
        }
        self.wrong += 1;
        if self.wrong >= TRIES {
            self.wrong = 0;
            self.shut_until = Some(now + WAIT_AFTER_TRIES);
        }
        Entry::Wrong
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
    door: Mutex<Door>,
    /// What the streamer calls the bot.
    name: Mutex<String>,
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
    pub fn start(bind: impl ToSocketAddrs, access: Access) -> std::io::Result<Self> {
        let listener = TcpListener::bind(bind)?;
        let addr = listener.local_addr()?;
        let (command_tx, command_rx) = channel();
        let shared = Arc::new(Shared {
            state: Mutex::new(SubtitleState::default()),
            changed: Condvar::new(),
            commands: command_tx,
            door: Mutex::new(Door { access, wrong: 0, shut_until: None }),
            name: Mutex::new(Persona::DEFAULT_NAME.to_string()),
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

    /// URL to paste into an OBS browser source, on this PC.
    pub fn subtitles_url(&self) -> String {
        format!("http://{}/subtitles", reached_at(self.addr, Ipv4Addr::LOCALHOST.into()))
    }

    /// URL to open on the phone, if other devices were let in, or else on
    /// this PC.
    pub fn dashboard_url(&self) -> String {
        let ip = network_address().unwrap_or(Ipv4Addr::LOCALHOST.into());
        format!("http://{}/dashboard", reached_at(self.addr, ip))
    }

    /// What the dashboard calls the bot.
    pub fn set_name(&self, name: &str) {
        *self.shared.name.lock().unwrap() = name.to_string();
    }

    /// Changes the code, which signs every phone out.
    pub fn set_access(&self, access: Access) {
        *self.shared.door.lock().unwrap() = Door { access, wrong: 0, shut_until: None };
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

/// This PC's address on its network. Nothing is sent: choosing where a
/// packet would go is enough for Windows to say which address it'd use.
fn network_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    Some(socket.local_addr().ok()?.ip())
}

/// Where to reach a server listening at `addr`, which is `ip` if it listens
/// everywhere.
fn reached_at(addr: SocketAddr, ip: IpAddr) -> SocketAddr {
    if addr.ip().is_unspecified() {
        SocketAddr::new(ip, addr.port())
    } else {
        addr
    }
}

/// Whether a page is there for whoever asks. Other devices get the
/// dashboard and nothing else.
fn is_for(peer: IpAddr, path: &str) -> bool {
    peer.is_loopback() || matches!(path, "/dashboard" | "/sign-in" | "/command")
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

/// The page that asks for the code. `problem` is why the last one failed.
pub fn sign_in_page(problem: Option<&str>) -> String {
    let problem = problem
        .map(|problem| format!("<p id=\"problem\" role=\"alert\">{problem}</p>\n"))
        .unwrap_or_default();
    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Sign in to Galactic Deckhand</title>
<style>
  body {{ font-family: sans-serif; margin: 1rem; }}
  input, button {{ display: block; width: 100%; box-sizing: border-box; padding: 1.2rem;
    margin: 0.6rem 0; font-size: 1.3rem; border-radius: 0.6rem; }}
</style>
</head>
<body>
<h1>Sign in to Galactic Deckhand</h1>
{problem}<form method="post" action="/sign-in">
<label for="code">Sign-in code, from the Mix tab in Deckhand</label>
<input id="code" name="code" inputmode="numeric" autocomplete="one-time-code" required autofocus>
<button>Sign in</button>
</form>
</body>
</html>
"#
    )
}

/// `name` is what the streamer calls the bot.
pub fn dashboard_page(name: &str) -> String {
    let name = name.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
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
<button data-command="talk">Talk to {name}</button>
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
        if (response.status === 401) {
          // The code was changed. The page asks for the new one.
          location.reload();
          return;
        }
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
    .replace("{name}", &name)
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
    /// The token in the dashboard's cookie, if there is one.
    token: Option<String>,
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
    let mut token = None;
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
            } else if name.trim().eq_ignore_ascii_case("cookie") {
                token = value
                    .split(';')
                    .find_map(|cookie| cookie.trim().strip_prefix("deckhand="))
                    .map(str::to_string);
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
        token,
        cross_site: origin.is_some_and(|origin| origin != format!("http://{host}")),
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

fn respond(stream: &mut TcpStream, status: &str, content_type: &str, body: &str) {
    respond_with(stream, status, content_type, "", body);
}

/// `headers` are extra ones, each ending in a new line.
fn respond_with(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    headers: &str,
    body: &str,
) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\n\
         Content-Length: {}\r\nCache-Control: no-store\r\n{headers}\
         X-Frame-Options: DENY\r\nConnection: close\r\n\r\n{body}",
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
    let html = "text/html; charset=utf-8";
    if !stream.peer_addr().is_ok_and(|peer| is_for(peer.ip(), &request.path)) {
        respond(&mut stream, "403 Forbidden", "text/plain; charset=utf-8", "Only the dashboard can be used from other devices.");
        return;
    }
    let signed_in = request.token.as_deref().is_some_and(|token| {
        same(token, &shared.door.lock().unwrap().access.token)
    });
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/subtitles") | ("GET", "/") => {
            let options = SubtitleOptions::from_query(&request.query);
            respond(&mut stream, "200 OK", "text/html; charset=utf-8", &subtitles_page(options));
        }
        ("GET", "/dashboard") if signed_in => {
            let name = shared.name.lock().unwrap().clone();
            respond(&mut stream, "200 OK", html, &dashboard_page(&name));
        }
        ("GET", "/dashboard" | "/sign-in") => {
            respond(&mut stream, "200 OK", html, &sign_in_page(None));
        }
        ("POST", "/sign-in") => {
            let typed = request
                .body
                .split('&')
                .find_map(|pair| pair.strip_prefix("code="))
                .unwrap_or("");
            // A space in the code arrives as a plus or escaped as %20.
            let typed = typed.replace("%20", "");
            let entry = shared.door.lock().unwrap().try_code(&typed, Instant::now());
            match entry {
                Entry::Welcome(token) => respond_with(
                    &mut stream,
                    "303 See Other",
                    html,
                    // A year, or until the code is changed.
                    &format!(
                        "Location: /dashboard\r\nSet-Cookie: deckhand={token}; Path=/; \
                         Max-Age=31536000; HttpOnly; SameSite=Strict\r\n"
                    ),
                    "",
                ),
                Entry::Wrong => {
                    let page = sign_in_page(Some("That code isn't right. Try again."));
                    respond(&mut stream, "401 Unauthorized", html, &page);
                }
                Entry::Shut => {
                    let page = sign_in_page(Some("Too many wrong codes. Wait a minute, then try again."));
                    respond(&mut stream, "429 Too Many Requests", html, &page);
                }
            }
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
        ("POST", "/command") if !signed_in => {
            respond(&mut stream, "401 Unauthorized", "text/plain; charset=utf-8", "Sign in first.");
        }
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

    fn access() -> Access {
        Access { code: "12345678".into(), token: "t".repeat(64) }
    }

    fn post(server: &OverlayServer, path: &str, headers: &str, body: &str) -> String {
        let mut stream = TcpStream::connect(server.addr()).unwrap();
        let request = format!(
            "POST {path} HTTP/1.1\r\nHost: {}\r\n{headers}Content-Length: {}\r\n\r\n{body}",
            server.addr(),
            body.len()
        );
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    }

    #[test]
    fn the_dashboard_needs_the_code() {
        let server = OverlayServer::start("127.0.0.1:0", access()).unwrap();
        let commands = server.commands().unwrap();
        assert!(get(server.addr(), "/dashboard").contains("Sign-in code"));
        assert!(post(&server, "/command", "", "command=stop").contains("401"));
        assert!(post(&server, "/command", "Cookie: deckhand=guess\r\n", "command=stop").contains("401"));
        assert!(commands.try_recv().is_err());
        let wrong = post(&server, "/sign-in", "", "code=11111111");
        assert!(wrong.contains("401") && wrong.contains("role=\"alert\""));

        for typed in ["code=12345678", "code=1234+5678", "code=1234%205678"] {
            let welcome = post(&server, "/sign-in", "", typed);
            assert!(welcome.contains("303 See Other") && welcome.contains("HttpOnly"), "{welcome}");
        }
        let cookie = format!("Cookie: other=1; deckhand={}\r\n", "t".repeat(64));
        assert!(post(&server, "/command", &cookie, "command=stop").contains("200 OK"));
        assert_eq!(
            commands.recv_timeout(Duration::from_secs(2)).unwrap(),
            DashboardCommand::StopTalking
        );

        server.set_access(Access::new().unwrap());
        assert!(post(&server, "/command", &cookie, "command=stop").contains("401"));
    }

    #[test]
    fn guessing_the_code_is_stopped() {
        let mut door = Door { access: access(), wrong: 0, shut_until: None };
        let now = Instant::now();
        for _ in 0..TRIES {
            assert!(matches!(door.try_code("0", now), Entry::Wrong));
        }
        assert!(matches!(door.try_code("12345678", now), Entry::Shut));
        let later = now + WAIT_AFTER_TRIES;
        assert!(matches!(door.try_code("12345678", later), Entry::Welcome(_)));
    }

    #[test]
    fn access_is_random_and_survives_being_saved() {
        let (one, two) = (Access::new().unwrap(), Access::new().unwrap());
        assert_ne!(one, two);
        assert_eq!(one.code().len(), 9);
        assert_eq!(Access::from_secret(&one.to_secret()), Some(one.clone()));
        assert!(!format!("{one:?}").contains(&one.code));
        for damaged in ["", "12345678", "1234:abcd", "12345678:"] {
            assert_eq!(Access::from_secret(damaged), None, "{damaged}");
        }
    }

    // Without listening beyond this PC, which has Windows Firewall ask.
    #[test]
    fn other_devices_get_the_dashboard_and_nothing_else() {
        let phone: IpAddr = "192.168.1.20".parse().unwrap();
        for path in ["/dashboard", "/sign-in", "/command"] {
            assert!(is_for(phone, path), "{path}");
        }
        for path in ["/subtitles", "/events", "/", "/health", "/dashboard/"] {
            assert!(!is_for(phone, path), "{path}");
            assert!(is_for(Ipv4Addr::LOCALHOST.into(), path), "{path}");
        }
    }

    #[test]
    fn addresses_are_ones_that_can_be_opened() {
        let pc: IpAddr = "192.168.1.10".parse().unwrap();
        let everywhere = "0.0.0.0:8765".parse().unwrap();
        assert_eq!(reached_at(everywhere, pc).to_string(), "192.168.1.10:8765");
        let here = "127.0.0.1:8765".parse().unwrap();
        assert_eq!(reached_at(here, pc), here);
    }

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
        let page = dashboard_page("Sample & <Co>");
        assert!(page.contains(">Talk to Sample &amp; &lt;Co&gt;</button>"));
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
        let server = OverlayServer::start("127.0.0.1:0", access()).unwrap();
        let addr = server.addr();
        assert!(get(addr, "/subtitles?size=64").contains("font-size: 64px"));
        assert!(get(addr, "/health").contains("200 OK"));
        assert!(get(addr, "/nope").contains("404"));

        let commands = server.commands().unwrap();
        assert!(server.commands().is_none());
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .write_all(
                b"POST /command HTTP/1.1\r\nHost: localhost\r\n\
                  Cookie: deckhand=tttttttttttttttttttttttttttttttttttttttttttttttttttttttttttttttt\r\n\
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
        let server = OverlayServer::start("127.0.0.1:0", access()).unwrap();
        let commands = server.commands().unwrap();
        let post = |origin: String| {
            let headers = format!("Origin: {origin}\r\nCookie: deckhand={}\r\n", "t".repeat(64));
            post(&server, "/command", &headers, "command=end-stream")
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
        let server = OverlayServer::start("127.0.0.1:0", access()).unwrap();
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
