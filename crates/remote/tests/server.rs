//! End-to-end checks against a real server on the loopback listener.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_channel::Receiver;
use futures_util::{SinkExt, StreamExt};
use maomi_remote::{
    AddressKind, Panel, PanelStatus, Remote, RemoteConfig, Request, TailscalePeer, TlsSource,
    WhoisSource,
};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{WebSocketStream, client_async};

type Ws = WebSocketStream<TcpStream>;

struct Server {
    remote: Remote,
    rx: Receiver<Request>,
    addr: SocketAddr,
    dir: PathBuf,
    /// Set for an HTTPS server: requests go through TLS to this name.
    tls: Option<ClientTls>,
}

struct ClientTls {
    domain: String,
    config: Arc<rustls::ClientConfig>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.remote.stop();
        _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn start(name: &str) -> Server {
    start_with(name, true, |_| {})
}

/// A loopback server; `fresh` empties its folder first, `tweak` changes the config.
fn start_with(name: &str, fresh: bool, tweak: impl FnOnce(&mut RemoteConfig)) -> Server {
    let dir = std::env::temp_dir().join(format!("maomi-remote-it-{name}-{}", std::process::id()));
    if fresh {
        _ = std::fs::remove_dir_all(&dir);
    }
    let mut config = RemoteConfig::new(0, false, dir.join("remote-devices.json"), "9.9.9");
    config.loopback = true;
    config.interfaces = false;
    config.tls = TlsSource::Off;
    tweak(&mut config);
    let (remote, rx) = Remote::start(config).expect("server starts");
    let served = remote.addresses();
    assert_eq!(served.len(), 1);
    assert_eq!(served[0].kind, AddressKind::Loopback);
    Server {
        addr: served[0].addr,
        remote,
        rx,
        dir,
        tls: None,
    }
}

struct Resp {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Resp {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

/// Sends one raw HTTP/1.1 request. `headers` replace nothing: pass Host yourself via `host`.
async fn raw(
    addr: SocketAddr,
    method: &str,
    path: &str,
    host: Option<&str>,
    headers: &[(&str, &str)],
    body: &str,
) -> Resp {
    let stream = TcpStream::connect(addr).await.unwrap();
    raw_on(stream, method, path, host, headers, body).await
}

/// [`raw`] over TLS to `tls.domain`; status 0 when the handshake fails.
async fn raw_tls(
    addr: SocketAddr,
    tls: &ClientTls,
    method: &str,
    path: &str,
    host: Option<&str>,
    headers: &[(&str, &str)],
    body: &str,
) -> Resp {
    let tcp = TcpStream::connect(addr).await.unwrap();
    let name = rustls::pki_types::ServerName::try_from(tls.domain.clone()).unwrap();
    match tokio_rustls::TlsConnector::from(tls.config.clone())
        .connect(name, tcp)
        .await
    {
        Ok(stream) => raw_on(stream, method, path, host, headers, body).await,
        Err(_) => Resp {
            status: 0,
            headers: vec![],
            body: String::new(),
        },
    }
}

async fn raw_on<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    method: &str,
    path: &str,
    host: Option<&str>,
    headers: &[(&str, &str)],
    body: &str,
) -> Resp {
    let mut text = format!("{method} {path} HTTP/1.1\r\n");
    if let Some(host) = host {
        text.push_str(&format!("Host: {host}\r\n"));
    }
    for (k, v) in headers {
        text.push_str(&format!("{k}: {v}\r\n"));
    }
    if method == "POST" {
        text.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    text.push_str("Connection: close\r\n\r\n");
    text.push_str(body);
    stream.write_all(text.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    _ = tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut buf)).await;
    let text = String::from_utf8_lossy(&buf).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|l| l.split(' ').nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect();
    Resp {
        status,
        headers,
        body: body.to_owned(),
    }
}

impl Server {
    fn host(&self) -> String {
        match &self.tls {
            Some(tls) => format!("{}:{}", tls.domain, self.addr.port()),
            None => self.addr.to_string(),
        }
    }

    fn origin(&self) -> String {
        let scheme = if self.tls.is_some() { "https" } else { "http" };
        format!("{scheme}://{}", self.host())
    }

    async fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Resp {
        let host = self.host();
        match &self.tls {
            Some(tls) => raw_tls(self.addr, tls, method, path, Some(&host), headers, body).await,
            None => raw(self.addr, method, path, Some(&host), headers, body).await,
        }
    }

    async fn get(&self, path: &str, cookie: Option<&str>) -> Resp {
        let cookie = cookie.map(|c| format!("maomi_remote={c}"));
        let mut headers = vec![];
        if let Some(c) = &cookie {
            headers.push(("Cookie", c.as_str()));
        }
        self.send("GET", path, &headers, "").await
    }

    async fn post(&self, path: &str, body: &str, cookie: Option<&str>) -> Resp {
        let origin = self.origin();
        let cookie = cookie.map(|c| format!("maomi_remote={c}"));
        let mut headers = vec![
            ("Origin", origin.as_str()),
            ("Content-Type", "application/json"),
        ];
        if let Some(c) = &cookie {
            headers.push(("Cookie", c.as_str()));
        }
        self.send("POST", path, &headers, body).await
    }

    /// The next request other than `Changed`.
    async fn next_request(&self) -> Request {
        loop {
            let r = tokio::time::timeout(Duration::from_secs(10), self.rx.recv())
                .await
                .expect("a request in time")
                .expect("channel open");
            if !matches!(r, Request::Changed) {
                return r;
            }
        }
    }

    /// Pairs a device; returns its cookie value.
    async fn pair(&self, name: &str) -> String {
        let code = self.remote.begin_pairing().code;
        let res = self
            .post(
                "/api/pair",
                &json!({"code": code, "name": name}).to_string(),
                None,
            )
            .await;
        assert_eq!(res.status, 202, "{}", res.body);
        let pair_id = res.json()["pairId"].as_str().unwrap().to_owned();
        let page_word = res.json()["word"].as_str().unwrap().to_owned();
        match self.next_request().await {
            Request::PairingAsked {
                pair_id: asked,
                name: asked_name,
                ip,
                word,
                ..
            } => {
                assert_eq!(asked, pair_id);
                // The phone page and the Allow prompt show the same words.
                assert_eq!(word, page_word);
                assert_eq!(asked_name, name.replace('\u{0007}', ""));
                assert!(ip.is_loopback());
            }
            other => panic!("expected PairingAsked, got {other:?}"),
        }
        assert_eq!(
            self.get(&format!("/api/pair/{pair_id}"), None).await.json()["state"],
            "waiting"
        );
        self.remote.decide_pairing(&pair_id, true);
        assert!(matches!(
            self.next_request().await,
            Request::PairingClosed { .. }
        ));
        let res = self.get(&format!("/api/pair/{pair_id}"), None).await;
        assert_eq!(res.json()["state"], "allowed");
        let cookie = res
            .header("set-cookie")
            .expect("cookie on the first allowed poll")
            .to_owned();
        assert!(
            cookie.contains("HttpOnly")
                && cookie.contains("SameSite=Strict")
                && cookie.contains("Max-Age=5184000")
        );
        // Secure exactly when served over HTTPS.
        assert_eq!(cookie.contains("; Secure"), self.tls.is_some(), "{cookie}");
        let value = cookie
            .split(';')
            .next()
            .unwrap()
            .strip_prefix("maomi_remote=")
            .unwrap()
            .to_owned();
        let again = self.get(&format!("/api/pair/{pair_id}"), None).await;
        assert_eq!(again.json()["state"], "expired");
        assert!(again.header("set-cookie").is_none(), "cookie goes out once");
        value
    }

    async fn ws(&self, cookie: Option<&str>, origin: Option<&str>) -> Result<Ws, WsError> {
        let mut req = format!("ws://{}/ws", self.addr)
            .into_client_request()
            .unwrap();
        if let Some(o) = origin {
            req.headers_mut()
                .insert("Origin", HeaderValue::from_str(o).unwrap());
        }
        if let Some(c) = cookie {
            req.headers_mut().insert(
                "Cookie",
                HeaderValue::from_str(&format!("maomi_remote={c}")).unwrap(),
            );
        }
        let tcp = TcpStream::connect(self.addr).await.unwrap();
        client_async(req, tcp).await.map(|(ws, _)| ws)
    }

    async fn ready_ws(&self, cookie: &str) -> Ws {
        let mut ws = self
            .ws(Some(cookie), Some(&self.origin()))
            .await
            .expect("upgrade");
        send(&mut ws, json!({"type": "ready", "protocolVersion": 1})).await;
        let init = recv(&mut ws).await;
        assert_eq!(init["type"], "init");
        ws
    }
}

async fn send(ws: &mut Ws, v: Value) {
    ws.send(Message::text(v.to_string())).await.unwrap();
}

/// The next text frame as JSON.
async fn recv(ws: &mut Ws) -> Value {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("a frame in time")
            .expect("socket open")
            .expect("frame ok");
        if let Message::Text(t) = msg {
            return serde_json::from_str(t.as_str()).unwrap();
        }
    }
}

/// Waits for the close frame and returns its code.
async fn close_code(ws: &mut Ws) -> u16 {
    loop {
        match tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("close in time")
        {
            Some(Ok(Message::Close(Some(frame)))) => return u16::from(frame.code),
            Some(Ok(_)) => continue,
            other => panic!("expected a close frame, got {other:?}"),
        }
    }
}

async fn action(ws: &mut Ws, id: &str, name: &str, args: Value) -> Value {
    send(
        ws,
        json!({"type": "action", "requestId": id, "action": {"name": name, "args": args}}),
    )
    .await;
    recv(ws).await
}

fn panel(id: &str, chat: &str) -> Panel {
    Panel {
        id: id.into(),
        chat_id: chat.into(),
        cwd: if cfg!(windows) {
            "C:\\work".into()
        } else {
            "/work".into()
        },
        title: Some("Work".into()),
        session_id: Some("sess-1".into()),
        status: PanelStatus::Idle,
    }
}

#[tokio::test]
async fn serves_the_page_with_security_headers() {
    let s = start("page");
    let res = s.get("/", None).await;
    assert_eq!(res.status, 200);
    assert!(res.header("content-type").unwrap().starts_with("text/html"));
    assert_eq!(res.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(res.header("referrer-policy"), Some("no-referrer"));
    assert_eq!(res.header("x-frame-options"), Some("DENY"));
    let csp = res.header("content-security-policy").unwrap();
    assert!(
        csp.contains(&format!("connect-src 'self' ws://{}", s.addr))
            && csp.contains("frame-ancestors 'none'")
    );
    assert_eq!(s.get("/assets/../Cargo.toml", None).await.status, 404);
    assert_eq!(s.get("/assets/missing.js", None).await.status, 404);
    assert_eq!(s.get("/index.html", None).await.status, 404);
    let session = s.get("/api/session", None).await;
    assert_eq!(session.json(), json!({"paired": false}));
    assert_eq!(session.header("cache-control"), Some("no-store"));
}

#[tokio::test]
async fn host_header_must_match_the_listener() {
    let s = start("host");
    let bad_hosts = ["localhost:1", "evil.example", "127.0.0.1", "127.0.0.2:1"];
    for host in bad_hosts {
        let res = raw(s.addr, "GET", "/", Some(host), &[], "").await;
        assert_eq!(res.status, 403, "{host}");
        assert!(res.body.is_empty());
    }
    let missing = raw(s.addr, "GET", "/", None, &[], "").await;
    assert!(
        missing.status == 403 || missing.status == 400,
        "{}",
        missing.status
    );
    let host = s.host();
    let twice = raw(s.addr, "GET", "/", Some(&host), &[("Host", &host)], "").await;
    assert!(twice.status == 403 || twice.status == 400);
    let absolute = raw(
        s.addr,
        "GET",
        &format!("http://{host}/"),
        Some(&host),
        &[],
        "",
    )
    .await;
    assert_eq!(absolute.status, 403);
    assert_eq!(
        raw(s.addr, "GET", "/", Some(&host), &[], "").await.status,
        200
    );
}

#[tokio::test]
async fn post_needs_origin_json_and_a_small_body() {
    let s = start("post");
    s.remote.begin_pairing();
    let host = s.host();
    let origin = s.origin();
    let body = r#"{"code":"000000","name":"x"}"#;
    let no_origin = raw(
        s.addr,
        "POST",
        "/api/pair",
        Some(&host),
        &[("Content-Type", "application/json")],
        body,
    )
    .await;
    assert_eq!(no_origin.status, 403);
    let evil = [
        ("Origin", "http://evil.example"),
        ("Content-Type", "application/json"),
    ];
    assert_eq!(
        raw(s.addr, "POST", "/api/pair", Some(&host), &evil, body)
            .await
            .status,
        403
    );
    let text = [("Origin", origin.as_str()), ("Content-Type", "text/plain")];
    assert_eq!(
        raw(s.addr, "POST", "/api/pair", Some(&host), &text, body)
            .await
            .status,
        403
    );
    let big = format!(r#"{{"code":"000000","name":"{}"}}"#, "x".repeat(64 * 1024));
    assert_eq!(s.post("/api/pair", &big, None).await.status, 403);
    // A well-formed post with a wrong code reaches the pairing check.
    assert_eq!(s.post("/api/pair", body, None).await.status, 403);
    assert_eq!(s.post("/api/pair", "not json", None).await.status, 400);
    let put = raw(s.addr, "PUT", "/api/pair", Some(&host), &[], "").await;
    assert_eq!(put.status, 405);
}

/// Posts `len` bytes while reading the answer at the same time, as a browser does; write errors are ignored
/// so a server that closes early shows up as a lost answer (status 0), not a panic.
async fn post_streaming(s: &Server, len: usize, declare: bool) -> u16 {
    let stream = TcpStream::connect(s.addr).await.unwrap();
    let (mut rd, mut wr) = stream.into_split();
    let mut head = format!(
        "POST /api/pair HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nContent-Type: application/json\r\n",
        s.host(),
        s.origin()
    );
    if declare {
        head.push_str(&format!("Content-Length: {len}\r\n\r\n"));
    } else {
        head.push_str("Transfer-Encoding: chunked\r\n\r\n");
    }
    let writer = tokio::spawn(async move {
        _ = wr.write_all(head.as_bytes()).await;
        let chunk = vec![b'x'; 16 * 1024];
        let mut left = len;
        while left > 0 {
            let n = left.min(chunk.len());
            let ok = if declare {
                wr.write_all(&chunk[..n]).await
            } else {
                let mut framed = format!("{n:x}\r\n").into_bytes();
                framed.extend_from_slice(&chunk[..n]);
                framed.extend_from_slice(b"\r\n");
                wr.write_all(&framed).await
            };
            if ok.is_err() {
                return;
            }
            left -= n;
        }
        if !declare {
            _ = wr.write_all(b"0\r\n\r\n").await;
        }
        // A browser does not half-close: keep the write side open until the answer is read.
        std::future::pending::<()>().await;
    });
    let mut buf = Vec::new();
    _ = tokio::time::timeout(Duration::from_secs(10), rd.read_to_end(&mut buf)).await;
    writer.abort();
    let text = String::from_utf8_lossy(&buf);
    text.split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

#[tokio::test]
async fn refused_large_posts_still_get_their_answer() {
    let s = start("drain");
    for _ in 0..5 {
        // Declared over the limit: refused before reading, the body is drained so no reset eats the 403.
        assert_eq!(post_streaming(&s, 200 * 1024, true).await, 403);
        // No declared length: the limit trips while reading.
        assert_eq!(post_streaming(&s, 200 * 1024, false).await, 403);
    }
}

#[tokio::test]
async fn upgrade_needs_origin_and_a_device() {
    let s = start("upgrade");
    let cookie = s.pair("Phone").await;
    assert!(matches!(s.ws(Some(&cookie), None).await, Err(WsError::Http(r)) if r.status() == 403));
    assert!(
        matches!(s.ws(Some(&cookie), Some("http://evil.example")).await, Err(WsError::Http(r)) if r.status() == 403)
    );
    assert!(
        matches!(s.ws(None, Some(&s.origin())).await, Err(WsError::Http(r)) if r.status() == 401)
    );
    let bogus = "A".repeat(43);
    assert!(
        matches!(s.ws(Some(&bogus), Some(&s.origin())).await, Err(WsError::Http(r)) if r.status() == 401)
    );
    assert!(s.ws(Some(&cookie), Some(&s.origin())).await.is_ok());
}

#[tokio::test]
async fn pairing_happy_path() {
    let s = start("pair");
    let cookie = s.pair("Pixel\u{0007} 9").await;
    let session = s.get("/api/session", Some(&cookie)).await.json();
    assert_eq!(session["paired"], true);
    assert_eq!(session["device"]["name"], "Pixel 9");
    let devices = s.remote.devices();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].name, "Pixel 9");
    // The file holds the hash only.
    let text = std::fs::read_to_string(s.dir.join("remote-devices.json")).unwrap();
    assert!(!text.contains(&cookie));
    // The code was used up.
    assert!(s.remote.pairing_code().is_none());
}

#[tokio::test]
async fn denied_pairing_sets_no_cookie() {
    let s = start("deny");
    let code = s.remote.begin_pairing().code;
    let res = s
        .post(
            "/api/pair",
            &json!({"code": code, "name": "x"}).to_string(),
            None,
        )
        .await;
    let pair_id = res.json()["pairId"].as_str().unwrap().to_owned();
    s.remote.decide_pairing(&pair_id, false);
    let res = s.get(&format!("/api/pair/{pair_id}"), None).await;
    assert_eq!(res.json()["state"], "denied");
    assert!(res.header("set-cookie").is_none());
    assert_eq!(
        s.get("/api/pair/not-a-pair-id", None).await.json()["state"],
        "expired"
    );
    assert!(s.remote.devices().is_empty());
}

#[tokio::test]
async fn an_address_with_three_wrong_codes_is_shut_out_but_the_code_lives() {
    let s = start("wrong");
    let code = s.remote.begin_pairing().code;
    let wrong = if code == "000000" { "000001" } else { "000000" };
    for _ in 0..3 {
        let res = s
            .post(
                "/api/pair",
                &json!({"code": wrong, "name": "x"}).to_string(),
                None,
            )
            .await;
        assert_eq!(res.status, 403);
    }
    let res = s
        .post(
            "/api/pair",
            &json!({"code": code, "name": "x"}).to_string(),
            None,
        )
        .await;
    assert_eq!(res.status, 403);
    // Only that address is out: the code still lives for another device.
    assert!(s.remote.pairing_code().is_some());
}

#[tokio::test]
async fn pair_posts_are_rate_limited() {
    let s = start("rate");
    s.remote.begin_pairing();
    for _ in 0..10 {
        // Out of tries after three wrong answers, but every post still counts.
        let res = s
            .post("/api/pair", r#"{"code":"x","name":"x"}"#, None)
            .await;
        assert_eq!(res.status, 403);
    }
    let res = s
        .post("/api/pair", r#"{"code":"x","name":"x"}"#, None)
        .await;
    assert_eq!(res.status, 429);
}

#[tokio::test]
async fn unknown_and_revoked_tokens_get_401_and_revoking_closes_sockets() {
    let s = start("revoke");
    assert_eq!(
        s.post("/api/unpair", "{}", Some(&"A".repeat(43)))
            .await
            .status,
        401
    );
    assert_eq!(s.post("/api/unpair", "{}", None).await.status, 401);
    assert_eq!(s.get("/api/anything", None).await.status, 401);

    let cookie = s.pair("Phone").await;
    let mut ws = s.ready_ws(&cookie).await;
    let id = s.remote.devices()[0].id.clone();
    assert!(s.remote.revoke(&id));
    assert_eq!(close_code(&mut ws).await, 4401);
    assert_eq!(s.post("/api/unpair", "{}", Some(&cookie)).await.status, 401);
    assert_eq!(
        s.get("/api/session", Some(&cookie)).await.json(),
        json!({"paired": false})
    );

    // A device can unpair itself; its sockets close the same way.
    let cookie = s.pair("Tablet").await;
    let mut ws = s.ready_ws(&cookie).await;
    assert_eq!(s.post("/api/unpair", "{}", Some(&cookie)).await.status, 204);
    assert_eq!(close_code(&mut ws).await, 4401);
    assert!(s.remote.devices().is_empty());
}

#[tokio::test]
async fn the_newest_page_replaces_the_others() {
    let s = start("newest");
    let phone = s.pair("Phone").await;
    let tablet = s.pair("Tablet").await;
    let mut first = s.ready_ws(&phone).await;
    // Same device (a second tab) ...
    let mut second = s.ready_ws(&phone).await;
    assert_eq!(close_code(&mut first).await, 4409);
    // ... and another device both take over.
    let mut third = s.ready_ws(&tablet).await;
    assert_eq!(close_code(&mut second).await, 4409);
    let r = action(&mut third, "r1", "remotePanels", json!([])).await;
    assert_eq!(r["ok"], true, "{r}");
    // The replaced socket leaves the hub just after its close frame is sent.
    let mut connected = Vec::new();
    for _ in 0..50 {
        connected = s
            .remote
            .devices()
            .into_iter()
            .map(|d| (d.name, d.connected))
            .collect();
        if connected.contains(&("Phone".into(), false)) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        connected.contains(&("Tablet".into(), true)),
        "{connected:?}"
    );
    assert!(
        connected.contains(&("Phone".into(), false)),
        "{connected:?}"
    );
}

#[tokio::test]
async fn one_address_cannot_take_every_connection() {
    let s = start("per-address");
    let mut held = Vec::new();
    for _ in 0..16 {
        held.push(TcpStream::connect(s.addr).await.unwrap());
    }
    // The 17th is accepted by the OS, then closed by the server without an answer.
    let mut extra = TcpStream::connect(s.addr).await.unwrap();
    extra
        .write_all(format!("GET / HTTP/1.1\r\nHost: {}\r\n\r\n", s.host()).as_bytes())
        .await
        .ok();
    let mut buf = [0u8; 64];
    let n = tokio::time::timeout(Duration::from_secs(5), extra.read(&mut buf))
        .await
        .expect("closed in time")
        .unwrap_or(0);
    assert_eq!(n, 0);
    // A freed slot lets the address in again.
    drop(held.pop());
    let mut ok = false;
    for _ in 0..50 {
        if s.get("/", None).await.status == 200 {
            ok = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ok);
}

#[tokio::test]
async fn init_actions_and_replay_over_the_socket() {
    let s = start("ws");
    s.remote.set_theme("onyx", "dark");
    s.remote.set_panels(vec![panel("pane-1", "c-0123456789ab")]);
    let cookie = s.pair("Phone").await;
    let mut ws = s.ws(Some(&cookie), Some(&s.origin())).await.unwrap();
    send(&mut ws, json!({"type": "ready", "protocolVersion": 1})).await;
    let init = recv(&mut ws).await;
    assert_eq!(
        init["host"],
        json!({"kind": "remote", "version": "9.9.9", "capabilities": []})
    );
    assert_eq!(init["theme"], json!({"skin": "onyx", "mode": "dark"}));
    assert_eq!(init["remote"]["device"]["name"], "Phone");
    assert_eq!(init["remote"]["panels"][0]["chatId"], "c-0123456789ab");

    let r = action(&mut ws, "1", "setSetting", json!([])).await;
    assert_eq!(r["ok"], false);
    assert_eq!(r["error"]["code"], "not-allowed");
    let r = action(
        &mut ws,
        "2",
        "chatSend",
        json!(["c-0123456789ab", {"text": 5}]),
    )
    .await;
    assert_eq!(r["error"]["code"], "bad-request");
    let r = action(&mut ws, "3", "chatInterrupt", json!(["c-ffffffffffff"])).await;
    assert_eq!(r["error"]["code"], "unknown-chat");
    let r = action(&mut ws, "4", "remotePanels", json!([])).await;
    assert_eq!(r["result"][0]["id"], "pane-1");

    // Events before the subscription are replayed after the chatStart result.
    s.remote
        .publish("pane-1", json!({"kind": "init", "sessionId": "sess-1"}));
    s.remote
        .publish("pane-1", json!({"kind": "state", "state": "working"}));
    s.remote
        .publish("pane-1", json!({"kind": "textDelta", "text": "hi"}));
    let r = action(&mut ws, "5", "chatStart", json!([{"panel": "pane-1"}])).await;
    assert_eq!(
        r,
        json!({"type": "actionResult", "requestId": "5", "ok": true, "result": {"chatId": "c-0123456789ab"}})
    );
    let replay: Vec<Value> = vec![
        recv(&mut ws).await,
        recv(&mut ws).await,
        recv(&mut ws).await,
    ];
    let kinds: Vec<&str> = replay
        .iter()
        .map(|v| v["event"]["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["init", "state", "textDelta"]);
    assert_eq!(
        replay
            .iter()
            .map(|v| v["seq"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [1, 2, 3]
    );
    s.remote.publish("pane-1", json!({"kind": "assistant"}));
    let live = recv(&mut ws).await;
    assert_eq!(
        (live["seq"].as_u64(), live["chatId"].as_str()),
        (Some(4), Some("c-0123456789ab"))
    );
    s.remote.resync("pane-1");
    assert_eq!(
        recv(&mut ws).await,
        json!({"type": "chatResync", "chatId": "c-0123456789ab"})
    );

    // A call that needs the app goes out as a Request with the pane resolved.
    send(&mut ws, json!({"type": "action", "requestId": "6", "action": {"name": "chatSend", "args": ["c-0123456789ab", {"text": "go"}]}})).await;
    match s.next_request().await {
        Request::Action {
            panel_id,
            name,
            args,
            reply,
            ..
        } => {
            assert_eq!(panel_id.as_deref(), Some("pane-1"));
            assert_eq!(name, "chatSend");
            assert_eq!(args[1]["text"], "go");
            reply.send(Ok(Value::Null));
        }
        other => panic!("expected an action, got {other:?}"),
    }
    assert_eq!(
        recv(&mut ws).await,
        json!({"type": "actionResult", "requestId": "6", "ok": true, "result": null})
    );

    send(&mut ws, json!({"type": "action", "requestId": "7", "action": {"name": "chatModelsCached", "args": []}})).await;
    match s.next_request().await {
        Request::Action {
            reply, panel_id, ..
        } => {
            assert!(panel_id.is_none());
            drop(reply);
        }
        other => panic!("expected an action, got {other:?}"),
    }
    let r = recv(&mut ws).await;
    assert_eq!(
        (r["ok"].as_bool(), r["error"]["code"].as_str()),
        (Some(false), Some("failed"))
    );

    // Panel list changes are pushed; an unchanged list is not.
    s.remote.set_panels(vec![panel("pane-1", "c-0123456789ab")]);
    let mut working = panel("pane-1", "c-0123456789ab");
    working.status = PanelStatus::Working;
    s.remote.set_panels(vec![working]);
    let pushed = recv(&mut ws).await;
    assert_eq!(pushed["type"], "remotePanels");
    assert_eq!(pushed["panels"][0]["status"], "working");
    s.remote.set_theme("mochi", "light");
    assert_eq!(
        recv(&mut ws).await,
        json!({"type": "theme", "theme": {"skin": "mochi", "mode": "light"}})
    );

    let r = action(&mut ws, "8", "chatClose", json!(["c-0123456789ab"])).await;
    assert_eq!(r["result"], Value::Null);
    s.remote.publish("pane-1", json!({"kind": "assistant"}));
    s.remote.set_theme("aurora", "dark");
    assert_eq!(
        recv(&mut ws).await["type"],
        "theme",
        "no chat event after chatClose"
    );
}

#[tokio::test]
async fn stop_closes_sockets() {
    let s = start("stop");
    let cookie = s.pair("Phone").await;
    let mut ws = s.ready_ws(&cookie).await;
    s.remote.stop();
    assert_eq!(close_code(&mut ws).await, 1001);
}

#[tokio::test]
async fn serves_the_home_screen_manifest_and_icons() {
    let s = start("pwa");
    let page = s.get("/", None).await;
    assert!(page.body.contains("/assets/manifest.webmanifest"));
    let res = s.get("/assets/manifest.webmanifest", None).await;
    assert_eq!(res.status, 200);
    assert_eq!(
        res.header("content-type"),
        Some("application/manifest+json")
    );
    assert_eq!(res.json()["display"], "standalone");
    for icon in [
        "apple-touch-icon.png",
        "icon-192.png",
        "icon-512.png",
        "icon-maskable-512.png",
    ] {
        let res = s.get(&format!("/assets/{icon}"), None).await;
        assert_eq!(
            (res.status, res.header("content-type")),
            (200, Some("image/png")),
            "{icon}"
        );
    }
    // The service worker is served over HTTPS only (see https_serves_the_ts_net_name_with_a_secure_cookie).
    assert_eq!(s.get("/sw.js", None).await.status, 404);
}

/// A server that treats loopback peers like Tailscale ones, with 127.0.0.1 owned by `peer_user` and the PC by
/// account 1.
fn start_tailscale(name: &str, fresh: bool, peer_user: Option<u64>) -> Server {
    start_with(name, fresh, |c| {
        c.loopback_as_tailscale = true;
        c.whois = WhoisSource::Fake {
            own_user: 1,
            peers: Arc::new(move |_| {
                peer_user.map(|user| TailscalePeer {
                    node: "nPhone".into(),
                    user: Some(user),
                    device: "pixel".into(),
                    login: "me@example.com".into(),
                })
            }),
        };
    })
}

#[tokio::test]
async fn tailscale_peers_of_the_own_account_pair() {
    let s = start_tailscale("ts-own", true, Some(1));
    let code = s.remote.begin_pairing().code;
    let res = s
        .post(
            "/api/pair",
            &json!({"code": code, "name": "Phone"}).to_string(),
            None,
        )
        .await;
    assert_eq!(res.status, 202);
    match s.next_request().await {
        Request::PairingAsked { tailscale, .. } => {
            let peer = tailscale.expect("the Tailscale node is in the Allow prompt");
            assert_eq!(
                (peer.device.as_str(), peer.login.as_str()),
                ("pixel", "me@example.com")
            );
        }
        other => panic!("expected PairingAsked, got {other:?}"),
    }
}

#[tokio::test]
async fn tailscale_peers_of_other_accounts_and_unknown_peers_are_refused() {
    for (name, user) in [("ts-other", Some(2)), ("ts-unknown", None)] {
        let s = start_tailscale(name, true, user);
        assert_eq!(s.get("/", None).await.status, 403, "{name}");
        s.remote.begin_pairing();
        let res = s
            .post("/api/pair", r#"{"code": "000000", "name": "x"}"#, None)
            .await;
        assert_eq!(res.status, 403, "{name}");
        assert!(res.body.contains("Tailscale"), "{name}: {}", res.body);
    }
}

#[tokio::test]
async fn a_cookie_works_only_from_the_node_it_paired_from() {
    // Paired without Tailscale (no node), then used over "Tailscale": refused.
    let lan = start_with("ts-bind", true, |_| {});
    let cookie = lan.pair("Phone").await;
    let ts = start_tailscale("ts-bind", false, Some(1));
    assert_eq!(
        ts.get("/api/session", Some(&cookie)).await.json()["paired"],
        false
    );
    assert!(ts.ws(Some(&cookie), Some(&ts.origin())).await.is_err());
    // The same cookie still works where it paired.
    assert_eq!(
        lan.get("/api/session", Some(&cookie)).await.json()["paired"],
        true
    );
}

/// An HTTPS server like [`start_tailscale`] (peers of account 1) with a self-signed cert for `domain`.
fn start_https(name: &str, domain: &str) -> Server {
    start_https_with(name, domain, true)
}

fn start_https_with(name: &str, domain: &str, fresh: bool) -> Server {
    let cert = rcgen::generate_simple_self_signed(vec![domain.to_owned()]).unwrap();
    let pem = format!("{}{}", cert.cert.pem(), cert.key_pair.serialize_pem());
    let mut s = start_with(name, fresh, |c| {
        c.loopback_as_tailscale = true;
        c.tls = TlsSource::Fixed {
            domain: domain.to_owned(),
            pem: pem.into_bytes(),
        };
        c.whois = WhoisSource::Fake {
            own_user: 1,
            peers: Arc::new(|_| {
                Some(TailscalePeer {
                    node: "nPhone".into(),
                    user: Some(1),
                    device: "pixel".into(),
                    login: "me@example.com".into(),
                })
            }),
        };
    });
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert.cert.der().clone()).unwrap();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    s.tls = Some(ClientTls {
        domain: domain.to_owned(),
        config: Arc::new(config),
    });
    s
}

#[tokio::test]
async fn https_serves_the_ts_net_name_with_a_secure_cookie() {
    let domain = "pc.tail0000.ts.net";
    let s = start_https("https", domain);
    let port = s.addr.port();
    assert_eq!(
        s.remote.addresses()[0].url,
        format!("https://{domain}:{port}")
    );
    assert_eq!(s.remote.https_problem(), None);
    assert_eq!(s.get("/", None).await.status, 200);
    let sw = s.get("/sw.js", None).await;
    assert_eq!(
        (sw.status, sw.header("content-type")),
        (200, Some("text/javascript; charset=utf-8"))
    );
    assert!(sw.body.contains("maomi-shell-"));

    // Over TLS, only the ts.net name is a valid Host.
    let tls = s.tls.as_ref().unwrap();
    let by_ip = s.addr.to_string();
    let res = raw_tls(s.addr, tls, "GET", "/", Some(&by_ip), &[], "").await;
    assert_eq!(res.status, 403);
    // Plain HTTP on the HTTPS port gets no answer.
    let plain = raw(s.addr, "GET", "/", Some(&s.host()), &[], "").await;
    assert_eq!(plain.status, 0);
    // An http:// Origin is refused on POST.
    let http_origin = format!("http://{}", s.host());
    let res = s
        .send(
            "POST",
            "/api/pair",
            &[
                ("Origin", http_origin.as_str()),
                ("Content-Type", "application/json"),
            ],
            r#"{"code": "000000", "name": "x"}"#,
        )
        .await;
    assert_eq!(res.status, 403);

    // Pairing works over HTTPS and its cookie is Secure (checked in `pair`).
    let cookie = s.pair("Phone").await;
    assert_eq!(
        s.get("/api/session", Some(&cookie)).await.json()["paired"],
        true
    );
}

#[tokio::test]
async fn a_bad_cert_serves_plain_http_and_says_why() {
    let s = start_with("https-bad", true, |c| {
        c.loopback_as_tailscale = true;
        c.tls = TlsSource::Fixed {
            domain: "pc.tail0000.ts.net".into(),
            pem: b"not a cert".to_vec(),
        };
    });
    assert!(s.remote.addresses()[0].url.starts_with("http://"));
    let why = s.remote.https_problem().expect("a reason");
    assert!(why.contains("certificate"), "{why}");
}

#[tokio::test]
async fn a_pin_locks_devices_until_they_unlock() {
    let first = start("lock");
    assert_eq!(
        first.remote.set_pin(Some("12")),
        Err("The PIN must be 4 to 12 digits.")
    );
    first.remote.set_pin(Some("2468")).unwrap();
    assert!(first.remote.has_pin());
    // Just paired: unlocked.
    let cookie = first.pair("Phone").await;
    assert_eq!(
        first.get("/api/session", Some(&cookie)).await.json()["locked"],
        false
    );
    assert!(first.ws(Some(&cookie), Some(&first.origin())).await.is_ok());
    first.remote.stop();

    // After a restart every device starts locked; the PIN stays in the device file.
    let s = start_with("lock", false, |_| {});
    assert!(s.remote.has_pin());
    assert_eq!(
        s.get("/api/session", Some(&cookie)).await.json()["locked"],
        true
    );
    match s.ws(Some(&cookie), Some(&s.origin())).await {
        Err(WsError::Http(res)) => assert_eq!(res.status(), 423),
        other => panic!("expected 423, got {:?}", other.map(|_| ())),
    }
    let wrong = s
        .post("/api/unlock", r#"{"pin": "1111"}"#, Some(&cookie))
        .await;
    assert_eq!(
        (wrong.status, wrong.json()["left"].as_u64()),
        (403, Some(4))
    );
    assert_eq!(
        s.post("/api/unlock", r#"{"pin": "2468"}"#, None)
            .await
            .status,
        401
    );
    let right = s
        .post("/api/unlock", r#"{"pin": "2468"}"#, Some(&cookie))
        .await;
    assert_eq!(right.status, 204);
    assert_eq!(
        s.get("/api/session", Some(&cookie)).await.json()["locked"],
        false
    );
    s.ready_ws(&cookie).await;

    // Clearing the PIN unlocks everyone.
    s.remote.set_pin(None).unwrap();
    assert!(!s.remote.has_pin());
}

#[tokio::test]
async fn five_wrong_pins_revoke_the_device() {
    let first = start("lock-wrong");
    first.remote.set_pin(Some("2468")).unwrap();
    let cookie = first.pair("Phone").await;
    first.remote.stop();
    let s = start_with("lock-wrong", false, |_| {});
    for left in (1..5).rev() {
        let res = s
            .post("/api/unlock", r#"{"pin": "0000"}"#, Some(&cookie))
            .await;
        assert_eq!(res.json()["left"].as_u64(), Some(left));
    }
    let last = s
        .post("/api/unlock", r#"{"pin": "0000"}"#, Some(&cookie))
        .await;
    assert_eq!(last.status, 401);
    assert_eq!(
        s.get("/api/session", Some(&cookie)).await.json()["paired"],
        false
    );
    assert!(s.remote.devices().is_empty());
}

#[tokio::test]
async fn without_a_pin_nothing_locks() {
    let first = start("lock-none");
    let cookie = first.pair("Phone").await;
    first.remote.stop();
    let s = start_with("lock-none", false, |_| {});
    assert_eq!(
        s.get("/api/session", Some(&cookie)).await.json()["locked"],
        false
    );
    assert_eq!(
        s.post("/api/unlock", r#"{"pin": "1234"}"#, Some(&cookie))
            .await
            .status,
        204
    );
    s.ready_ws(&cookie).await;
}

/// A software passkey: one P-256 key and the answers a browser would send for it.
struct FakePasskey {
    pair: ring::signature::EcdsaKeyPair,
    rng: ring::rand::SystemRandom,
    id: Vec<u8>,
}

fn b64(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn unb64(text: &str) -> Vec<u8> {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(text)
        .unwrap()
}

fn sha(data: &[u8]) -> Vec<u8> {
    ring::digest::digest(&ring::digest::SHA256, data)
        .as_ref()
        .to_vec()
}

impl FakePasskey {
    fn new() -> Self {
        use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair};
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng)
            .unwrap();
        Self {
            pair,
            rng,
            id: vec![42; 16],
        }
    }

    fn client_data(kind: &str, challenge: &str, origin: &str) -> Vec<u8> {
        json!({"type": kind, "challenge": challenge, "origin": origin})
            .to_string()
            .into_bytes()
    }

    /// rpIdHash, flags UP + UV (+ AT), count 0, and the credential when attested.
    fn auth_data(&self, rp_id: &str, attested: bool) -> Vec<u8> {
        use ring::signature::KeyPair as _;
        let mut d = sha(rp_id.as_bytes());
        d.push(if attested { 0x45 } else { 0x05 });
        d.extend_from_slice(&[0, 0, 0, 0]);
        if attested {
            let point = self.pair.public_key().as_ref();
            d.extend_from_slice(&[0u8; 16]);
            d.extend_from_slice(&(self.id.len() as u16).to_be_bytes());
            d.extend_from_slice(&self.id);
            d.extend_from_slice(&[0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20]);
            d.extend_from_slice(&point[1..33]);
            d.extend_from_slice(&[0x22, 0x58, 0x20]);
            d.extend_from_slice(&point[33..65]);
        }
        d
    }

    /// The body of `POST /api/passkey/register`.
    fn register(&self, options: &Value, origin: &str) -> Value {
        let rp_id = options["rpId"].as_str().unwrap();
        let cd = Self::client_data(
            "webauthn.create",
            options["challenge"].as_str().unwrap(),
            origin,
        );
        let auth = self.auth_data(rp_id, true);
        // {"fmt": "none", "attStmt": {}, "authData": …}
        let mut att = vec![0xa3, 0x63];
        att.extend_from_slice(b"fmt");
        att.push(0x64);
        att.extend_from_slice(b"none");
        att.push(0x67);
        att.extend_from_slice(b"attStmt");
        att.extend_from_slice(&[0xa0, 0x68]);
        att.extend_from_slice(b"authData");
        att.push(0x59);
        att.extend_from_slice(&(auth.len() as u16).to_be_bytes());
        att.extend_from_slice(&auth);
        json!({"clientDataJSON": b64(&cd), "attestationObject": b64(&att)})
    }

    /// The body of a passkey `POST /api/unlock`.
    fn unlock(&self, options: &Value, origin: &str) -> Value {
        let rp_id = options["rpId"].as_str().unwrap();
        let cd = Self::client_data(
            "webauthn.get",
            options["challenge"].as_str().unwrap(),
            origin,
        );
        let auth = self.auth_data(rp_id, false);
        let mut signed = auth.clone();
        signed.extend_from_slice(&sha(&cd));
        let sig = self.pair.sign(&self.rng, &signed).unwrap();
        json!({"passkey": {
            "id": b64(&self.id), "clientDataJSON": b64(&cd),
            "authenticatorData": b64(&auth), "signature": b64(sig.as_ref()),
        }})
    }
}

#[tokio::test]
async fn a_passkey_unlocks_and_answers_once() {
    let domain = "pc.tail0000.ts.net";
    let first = start_https("passkey", domain);
    first.remote.set_pin(Some("2468")).unwrap();
    let cookie = first.pair("Phone").await;
    let session = first.get("/api/session", Some(&cookie)).await.json();
    assert_eq!(
        (
            session["passkey"].as_bool(),
            session["passkeySetup"].as_bool()
        ),
        (Some(false), Some(true))
    );
    let fake = FakePasskey::new();
    let options = first
        .post(
            "/api/passkey/options",
            r#"{"purpose": "register"}"#,
            Some(&cookie),
        )
        .await
        .json();
    assert_eq!(options["rpId"], domain);
    let body = fake.register(&options, &first.origin()).to_string();
    let res = first
        .post("/api/passkey/register", &body, Some(&cookie))
        .await;
    assert_eq!(res.status, 204);
    // The challenge answered once.
    assert_eq!(
        first
            .post("/api/passkey/register", &body, Some(&cookie))
            .await
            .status,
        400
    );
    assert_eq!(first.remote.devices()[0].passkeys, 1);
    first.remote.stop();

    // Restarted: locked; the passkey unlocks.
    let s = start_https_with("passkey", domain, false);
    let session = s.get("/api/session", Some(&cookie)).await.json();
    assert_eq!(
        (session["locked"].as_bool(), session["passkey"].as_bool()),
        (Some(true), Some(true))
    );
    assert_eq!(
        s.post(
            "/api/passkey/options",
            r#"{"purpose": "register"}"#,
            Some(&cookie)
        )
        .await
        .status,
        423,
        "no new passkey while locked"
    );
    let options = s
        .post(
            "/api/passkey/options",
            r#"{"purpose": "unlock"}"#,
            Some(&cookie),
        )
        .await
        .json();
    assert_eq!(unb64(options["credentials"][0].as_str().unwrap()), fake.id);
    let body = fake.unlock(&options, &s.origin()).to_string();
    assert_eq!(
        s.post("/api/unlock", &body, Some(&cookie)).await.status,
        204
    );
    assert_eq!(
        s.get("/api/session", Some(&cookie)).await.json()["locked"],
        false
    );
    // A replayed answer has no challenge left: refused without a check, so no wrong try is counted.
    let replay = s.post("/api/unlock", &body, Some(&cookie)).await;
    assert_eq!(replay.status, 409);

    // Another key with the same id is refused.
    let options = s
        .post(
            "/api/passkey/options",
            r#"{"purpose": "unlock"}"#,
            Some(&cookie),
        )
        .await
        .json();
    let thief = FakePasskey::new();
    let res = s
        .post(
            "/api/unlock",
            &thief.unlock(&options, &s.origin()).to_string(),
            Some(&cookie),
        )
        .await;
    assert_eq!((res.status, res.json()["left"].as_u64()), (403, Some(4)));

    // Settings can forget it; the PIN still unlocks.
    let id = s.remote.devices()[0].id.clone();
    assert!(s.remote.clear_passkeys(&id));
    assert_eq!(
        s.get("/api/session", Some(&cookie)).await.json()["passkey"],
        false
    );
}

#[tokio::test]
async fn passkeys_need_https() {
    let s = start("passkey-http");
    let cookie = s.pair("Phone").await;
    let res = s
        .post(
            "/api/passkey/options",
            r#"{"purpose": "register"}"#,
            Some(&cookie),
        )
        .await;
    assert_eq!(res.status, 404);
    assert_eq!(
        s.get("/api/session", Some(&cookie)).await.json()["passkeySetup"],
        false
    );
}

#[tokio::test]
async fn parallel_pin_guesses_get_five_tries_at_most() {
    let first = start("lock-parallel");
    first.remote.set_pin(Some("2468")).unwrap();
    let cookie = first.pair("Phone").await;
    // Unlocked: nothing is checked, so the PIN cannot be guessed here.
    assert_eq!(
        first
            .post("/api/unlock", r#"{"pin": "0000"}"#, Some(&cookie))
            .await
            .status,
        204
    );
    first.remote.stop();
    let s = start_with("lock-parallel", false, |_| {});
    let guesses = (0..12).map(|i| {
        let body = format!(r#"{{"pin": "{:04}"}}"#, 1000 + i);
        let s = &s;
        let cookie = cookie.clone();
        async move { s.post("/api/unlock", &body, Some(&cookie)).await.status }
    });
    let statuses = futures_util::future::join_all(guesses).await;
    let wrong = statuses.iter().filter(|c| **c == 403).count();
    assert!(wrong <= 4, "{statuses:?}");
    assert!(
        statuses.iter().all(|c| *c == 403 || *c == 401),
        "{statuses:?}"
    );
    assert!(s.remote.devices().is_empty(), "revoked");
}
