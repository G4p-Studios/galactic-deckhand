//! Signing in to Mastodon in the browser, as other clients do, so nobody
//! has to make an access token by hand.
//!
//! 1. Deckhand registers itself with the server, for this sign-in only.
//! 2. The browser opens on the server's own page, where the person agrees.
//!    Deckhand never sees their password.
//! 3. The server sends the browser to an address on this PC that Deckhand
//!    is listening at, with a code, which is exchanged for a token.
//!
//! Only reading notifications and the account's own details is asked for.
//! `state` proves the answer is to this sign-in and not something another
//! page sent, and PKCE that a code can't be used by anybody else.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{Error, build_agent, instance_base_url};

const SCOPES: &str = "read:notifications read:accounts";
/// How long to wait for someone to agree in the browser.
const PATIENCE: Duration = Duration::from_secs(10 * 60);

/// A signed in account.
#[derive(Clone, PartialEq, Eq)]
pub struct Account {
    /// Such as "https://mastodon.social".
    pub server: String,
    /// Such as "@alex@mastodon.social".
    pub name: String,
    pub token: String,
    client_id: String,
    client_secret: String,
}

impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Account({}, redacted)", self.name)
    }
}

impl Account {
    /// For the app to keep somewhere safe.
    pub fn to_secret(&self) -> String {
        json!({
            "server": self.server,
            "name": self.name,
            "token": self.token,
            "client_id": self.client_id,
            "client_secret": self.client_secret,
        })
        .to_string()
    }

    pub fn from_secret(secret: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(secret).ok()?;
        let part = |name| text(&value, name).ok();
        Some(Self {
            server: part("server")?,
            name: part("name")?,
            token: part("token")?,
            client_id: part("client_id")?,
            client_secret: part("client_secret")?,
        })
    }

    /// Tells the server to forget the token.
    pub fn sign_out(&self) -> Result<(), Error> {
        post(
            &format!("{}/oauth/revoke", self.server),
            &[
                ("client_id", &self.client_id),
                ("client_secret", &self.client_secret),
                ("token", &self.token),
            ],
        )
        .map(|_| ())
    }
}

/// A sign-in that's waiting for the browser.
pub struct SignIn {
    /// The page to open.
    pub page: String,
    listener: TcpListener,
    server: String,
    client_id: String,
    client_secret: String,
    redirect: String,
    state: String,
    verifier: String,
}

/// Why there's no account at the end of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotSignedIn {
    /// Called off, in Deckhand or by nobody answering.
    Cancelled,
    /// The person said no in the browser.
    Refused,
    Failed(String),
}

impl From<Error> for NotSignedIn {
    fn from(error: Error) -> Self {
        Self::Failed(error.to_string())
    }
}

impl SignIn {
    /// Registers with the server and gets ready for the browser's answer.
    pub fn start(server: &str) -> Result<Self, Error> {
        Self::start_at(instance_base_url(server)?)
    }

    fn start_at(server: String) -> Result<Self, Error> {
        let here = |e: std::io::Error| Error::Http(format!("couldn't listen on this PC: {e}"));
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(here)?;
        listener.set_nonblocking(true).map_err(here)?;
        let redirect = format!("http://{}/", listener.local_addr().map_err(here)?);
        let app = post(
            &format!("{server}/api/v1/apps"),
            &[
                ("client_name", "Galactic Deckhand"),
                ("redirect_uris", &redirect),
                ("scopes", SCOPES),
                ("website", "https://github.com/G4p-Studios/galactic-deckhand"),
            ],
        )?;
        let (state, verifier) = (random()?, random()?);
        let client_id = text(&app, "client_id")?;
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let page = format!(
            "{server}/oauth/authorize?response_type=code&client_id={}&redirect_uri={}&scope={}\
             &state={state}&code_challenge={challenge}&code_challenge_method=S256",
            escape(&client_id),
            escape(&redirect),
            escape(SCOPES),
        );
        Ok(Self {
            page,
            listener,
            server,
            client_secret: text(&app, "client_secret")?,
            client_id,
            redirect,
            state,
            verifier,
        })
    }

    /// Waits for the browser, then finishes signing in. Blocking; run it on
    /// its own thread.
    pub fn finish(self, cancel: &AtomicBool) -> Result<Account, NotSignedIn> {
        let code = self.wait(cancel)?;
        let token = post(
            &format!("{}/oauth/token", self.server),
            &[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("client_id", &self.client_id),
                ("client_secret", &self.client_secret),
                ("redirect_uri", &self.redirect),
                ("scope", SCOPES),
                ("code_verifier", &self.verifier),
            ],
        )?;
        let token = text(&token, "access_token")?;
        let mut response = build_agent()
            .get(format!("{}/api/v1/accounts/verify_credentials", self.server))
            .header("Authorization", &format!("Bearer {token}"))
            .call()
            .map_err(http)?;
        let person = read(&mut response)?;
        let host = self.server.split("://").last().unwrap_or(&self.server);
        Ok(Account {
            name: format!("@{}@{host}", text(&person, "username")?),
            token,
            server: self.server,
            client_id: self.client_id,
            client_secret: self.client_secret,
        })
    }

    /// Answers the browser until it brings the code.
    fn wait(&self, cancel: &AtomicBool) -> Result<String, NotSignedIn> {
        let until = Instant::now() + PATIENCE;
        while !cancel.load(Ordering::Relaxed) && Instant::now() < until {
            let Ok((stream, _)) = self.listener.accept() else {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            };
            if let Some(answer) = self.answer(stream) {
                return answer;
            }
        }
        Err(NotSignedIn::Cancelled)
    }

    /// Deals with one request. `None` if it wasn't the answer, such as a
    /// browser asking for an icon, or a page that doesn't know `state`.
    fn answer(&self, mut stream: TcpStream) -> Option<Result<String, NotSignedIn>> {
        stream.set_nonblocking(false).ok()?;
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        let mut reader = BufReader::new(stream.try_clone().ok()?);
        let mut first = String::new();
        reader.read_line(&mut first).ok()?;
        // The rest has to be read, or closing early loses the reply.
        let mut line = String::new();
        while reader.read_line(&mut line).is_ok_and(|read| read > 2) {
            line.clear();
        }
        let query = first
            .strip_prefix("GET /?")
            .and_then(|rest| rest.split(' ').next());
        let value = |name: &str| {
            query?
                .split('&')
                .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
                .map(unescape)
        };
        let ours = value("state").as_deref() == Some(self.state.as_str());
        let (status, words, answer) = match (ours, value("code"), value("error")) {
            (true, Some(code), _) => (
                "200 OK",
                "You're signed in. You can close this page and go back to Deckhand.",
                Some(Ok(code)),
            ),
            (true, None, Some(error)) if error == "access_denied" => (
                "200 OK",
                "Deckhand wasn't given access. You can close this page.",
                Some(Err(NotSignedIn::Refused)),
            ),
            (true, None, Some(error)) => {
                let why = value("error_description").unwrap_or(error);
                (
                    "200 OK",
                    "Something went wrong. Go back to Deckhand, which says what.",
                    Some(Err(NotSignedIn::Failed(why))),
                )
            }
            _ => ("404 Not Found", "There's nothing here.", None),
        };
        let page = format!(
            "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">\
             <title>Galactic Deckhand</title></head><body><h1>Galactic Deckhand</h1>\
             <p>{words}</p></body></html>"
        );
        let _ = write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n\
             Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{page}",
            page.len()
        );
        answer
    }
}

fn post(url: &str, form: &[(&str, &str)]) -> Result<Value, Error> {
    let mut response = build_agent()
        .post(url)
        .header("Accept", "application/json")
        .send_form(form.iter().copied())
        .map_err(http)?;
    read(&mut response)
}

fn http(error: ureq::Error) -> Error {
    match error {
        ureq::Error::StatusCode(403 | 404 | 405) => {
            Error::BadInstance("that doesn't seem to be a Mastodon server.".into())
        }
        ureq::Error::StatusCode(code) => Error::Http(format!("Mastodon answered HTTP {code}.")),
        other => Error::Http(format!("couldn't reach that server: {other}")),
    }
}

fn read(response: &mut ureq::http::Response<ureq::Body>) -> Result<Value, Error> {
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|e| Error::Http(e.to_string()))?;
    serde_json::from_str(&body)
        .map_err(|_| Error::BadInstance("that doesn't seem to be a Mastodon server.".into()))
}

fn text(value: &Value, name: &str) -> Result<String, Error> {
    value
        .get(name)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| Error::Parse(format!("there was no {name} in it")))
}

fn random() -> Result<String, Error> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| Error::Http(format!("no random numbers: {e}")))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn escape(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

fn unescape(text: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((&first, after)) = rest.split_first() {
        let escaped = (first == b'%')
            .then(|| after.get(..2))
            .flatten()
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        rest = match escaped {
            Some(byte) => {
                bytes.push(byte);
                &after[2..]
            }
            None => {
                bytes.push(if first == b'+' { b' ' } else { first });
                after
            }
        };
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::thread::JoinHandle;

    /// A pretend Mastodon, which gives back what it was asked.
    fn mastodon(answers: Vec<&'static str>) -> (String, JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let asked = std::thread::spawn(move || {
            let mut asked = Vec::new();
            for answer in answers {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let (mut request, mut length) = (String::new(), 0);
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                    request.push_str(&line);
                    if line == "\r\n" {
                        break;
                    }
                }
                let mut sent = vec![0; length];
                reader.read_exact(&mut sent).unwrap();
                request.push_str(&unescape(&String::from_utf8(sent).unwrap()));
                asked.push(request);
                write!(
                    reader.into_inner(),
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                )
                .unwrap();
            }
            asked
        });
        (address, asked)
    }

    const APP: &str = r#"{"client_id":"id","client_secret":"hush"}"#;

    /// Goes where a browser would be sent.
    fn browse(sign_in_redirect: &str, query: &str) -> String {
        let host = sign_in_redirect.trim_start_matches("http://").trim_end_matches('/');
        let mut stream = TcpStream::connect(host).unwrap();
        write!(stream, "GET /{query} HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
        let mut page = String::new();
        stream.read_to_string(&mut page).unwrap();
        page
    }

    fn go() -> AtomicBool {
        AtomicBool::new(false)
    }

    #[test]
    fn agreeing_in_the_browser_signs_in() {
        let (server, asked) =
            mastodon(vec![APP, r#"{"access_token":"tok"}"#, r#"{"username":"alex"}"#, "{}"]);
        let sign_in = SignIn::start_at(server.clone()).unwrap();
        assert!(sign_in.page.starts_with(&format!("{server}/oauth/authorize?")));
        assert!(sign_in.page.contains("scope=read%3Anotifications%20read%3Aaccounts"));
        let (redirect, state) = (sign_in.redirect.clone(), sign_in.state.clone());
        let verifier = sign_in.verifier.clone();
        let browser = std::thread::spawn(move || {
            // An icon, and a page that's guessing, come first and don't count.
            assert!(browse(&redirect, "favicon.ico").contains("404"));
            assert!(browse(&redirect, "?code=evil&state=guess").contains("404"));
            browse(&redirect, &format!("?code=a%2Bb&state={state}"))
        });
        let account = sign_in.finish(&go()).unwrap();
        assert!(browser.join().unwrap().contains("You're signed in"));
        assert_eq!(account.token, "tok");
        assert_eq!(account.name, format!("@alex@{}", server.trim_start_matches("http://")));
        account.sign_out().unwrap();

        let asked = asked.join().unwrap();
        assert!(asked[0].contains("POST /api/v1/apps ") && asked[0].contains("127.0.0.1"));
        assert!(asked[1].contains("code=a+b&") && asked[1].contains(&verifier), "{}", asked[1]);
        assert!(asked[2].contains("Bearer tok"));
        assert!(asked[3].contains("POST /oauth/revoke ") && asked[3].contains("token=tok"));
    }

    #[test]
    fn saying_no_is_not_an_error_message() {
        let (server, _asked) = mastodon(vec![APP]);
        let sign_in = SignIn::start_at(server).unwrap();
        let (redirect, state) = (sign_in.redirect.clone(), sign_in.state.clone());
        std::thread::spawn(move || browse(&redirect, &format!("?error=access_denied&state={state}")));
        assert_eq!(sign_in.finish(&go()), Err(NotSignedIn::Refused));
    }

    #[test]
    fn it_can_be_called_off() {
        let (server, _asked) = mastodon(vec![APP]);
        let sign_in = SignIn::start_at(server).unwrap();
        assert_eq!(sign_in.finish(&AtomicBool::new(true)), Err(NotSignedIn::Cancelled));
    }

    #[test]
    fn a_server_that_is_not_mastodon_is_said_so() {
        let (server, _asked) = mastodon(vec!["<html>"]);
        let error = SignIn::start_at(server).err().unwrap();
        assert!(error.to_string().contains("doesn't seem to be a Mastodon server"));
    }

    #[test]
    fn an_account_survives_being_saved_and_never_prints_its_token() {
        let account = Account {
            server: "https://example.social".into(),
            name: "@a@example.social".into(),
            token: "tok".into(),
            client_id: "id".into(),
            client_secret: "hush".into(),
        };
        assert_eq!(Account::from_secret(&account.to_secret()), Some(account.clone()));
        assert_eq!(Account::from_secret("an old pasted token"), None);
        assert!(!format!("{account:?}").contains("tok"));
    }
}
