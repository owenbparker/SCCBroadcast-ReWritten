//! The HTTP server every part answers on, shaped like the Python parts'
//! `BaseHTTPRequestHandler` + `ThreadingHTTPServer`, so a `do_GET`/`do_POST`
//! ports line by line:
//!
//! ```ignore
//! let server = http::serve("127.0.0.1", 8789, Arc::new(move |req: Req| {
//!     match (req.method.as_str(), req.path.as_str()) {
//!         ("GET", "/api/state") => Resp::json(&app.state()),
//!         ("OPTIONS", _) => Resp::options(),
//!         ("GET", p) => Resp::file_or_404(&web, p),
//!         _ => Resp::error("not found", 404),
//!     }
//! }))?;
//! ```
//!
//! Handlers are plain (blocking) functions, run on tokio's blocking pool, so
//! one can wait on a lock or a file like the Python threads did without
//! holding up the others. Long replies (server-sent events, big files) are
//! streamed from their own thread ([`Resp::stream`], [`Resp::sse`]).

use bytes::Bytes;
use futures_util::stream;
use http_body_util::{combinators::BoxBody, BodyExt, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde_json::Value;
use std::collections::HashMap;
use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{mpsc, watch};

/// A request, as the Python handlers saw it.
#[derive(Clone, Debug)]
pub struct Req {
    /// "GET", "POST", "OPTIONS", ...
    pub method: String,
    /// The raw request target (`self.path`): path + `?query`.
    pub target: String,
    /// `urlparse(self.path).path`: still percent-encoded.
    pub path: String,
    /// The raw query string (without `?`).
    pub query: String,
    /// Header names in lower case.
    pub headers: Vec<(String, String)>,
    /// `self.client_address[0]`: "127.0.0.1", "192.168.1.20", "::1".
    pub client: String,
    pub body: Bytes,
    /// The port it came in on.
    pub port: u16,
    /// Came in over https.
    pub tls: bool,
}

impl Req {
    /// A request for tests and internal calls.
    pub fn new(method: &str, target: &str, body: impl Into<Bytes>) -> Req {
        let (path, query) = split_target(target);
        Req {
            method: method.into(),
            target: target.into(),
            path,
            query,
            headers: vec![],
            client: "127.0.0.1".into(),
            body: body.into(),
            port: 0,
            tls: false,
        }
    }

    /// The header's value (`self.headers.get(name)`), any case.
    pub fn header(&self, name: &str) -> Option<&str> {
        let n = name.to_ascii_lowercase();
        self.headers.iter().find(|(k, _)| *k == n).map(|(_, v)| v.as_str())
    }

    /// `parse_qs(query)`: every value of every key (blank values dropped).
    pub fn qs(&self) -> HashMap<String, Vec<String>> {
        parse_qs(&self.query)
    }

    /// The first value of `name` in the query (`parse_qs(q).get(name, [None])[0]`).
    pub fn q(&self, name: &str) -> Option<String> {
        form_urlencoded::parse(self.query.as_bytes())
            .find(|(k, v)| k == name && !v.is_empty())
            .map(|(_, v)| v.into_owned())
    }

    /// The first value of `name`, blank ones included (`keep_blank_values=True`).
    pub fn q_blank(&self, name: &str) -> Option<String> {
        form_urlencoded::parse(self.query.as_bytes()).find(|(k, _)| k == name).map(|(_, v)| v.into_owned())
    }

    /// The path with %xx decoded (`unquote(path)`).
    pub fn path_unquoted(&self) -> String {
        crate::util::unquote(&self.path)
    }

    /// The body as JSON: an empty body is `{}` (the Python `_body()`).
    pub fn json(&self) -> Result<Value, String> {
        if self.body.iter().all(|b| b.is_ascii_whitespace()) {
            return Ok(Value::Object(Default::default()));
        }
        let text = std::str::from_utf8(&self.body).map_err(|e| e.to_string())?;
        crate::pyjson::loads(text).map_err(|e| crate::pyjson::loads_error(text).unwrap_or_else(|| python_json_error(&e)))
    }

    /// The body as a JSON object; anything else is `{}`.
    pub fn json_obj(&self) -> Value {
        match self.json() {
            Ok(v) if v.is_object() => v,
            _ => Value::Object(Default::default()),
        }
    }

    /// Came from this PC.
    pub fn is_local(&self) -> bool {
        crate::util::is_local(&self.client)
    }

    /// The cookies (`Cookie:` header).
    pub fn cookies(&self) -> HashMap<String, String> {
        let mut out = HashMap::new();
        for (k, v) in &self.headers {
            if k == "cookie" {
                for part in v.split(';') {
                    if let Some((a, b)) = part.split_once('=') {
                        out.insert(a.trim().to_string(), b.trim().to_string());
                    }
                }
            }
        }
        out
    }

    /// The Host header without the port.
    pub fn host_name(&self) -> String {
        let h = self.header("host").unwrap_or("127.0.0.1");
        if h.starts_with('[') {
            return h.split(']').next().unwrap_or("").trim_start_matches('[').to_string();
        }
        h.rsplit_once(':').map(|(a, _)| a).unwrap_or(h).to_string()
    }
}

/// The message Python's `json.loads` would give (close enough for replies).
fn python_json_error(e: &serde_json::Error) -> String {
    format!("Expecting value: line {} column {} (char {})", e.line(), e.column(), 0)
}

fn split_target(target: &str) -> (String, String) {
    // (an absolute-form target: drop scheme://host)
    let t = if let Some(rest) = target.strip_prefix("http://").or_else(|| target.strip_prefix("https://")) {
        rest.find('/').map(|i| &rest[i..]).unwrap_or("/")
    } else {
        target
    };
    let t = t.split('#').next().unwrap_or("");
    match t.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (t.to_string(), String::new()),
    }
}

/// `urllib.parse.parse_qs`.
pub fn parse_qs(q: &str) -> HashMap<String, Vec<String>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for (k, v) in form_urlencoded::parse(q.as_bytes()) {
        if !v.is_empty() {
            out.entry(k.into_owned()).or_default().push(v.into_owned());
        }
    }
    out
}

pub enum Body {
    Bytes(Bytes),
    Stream(mpsc::Receiver<Bytes>),
}

/// A reply.
pub struct Resp {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Body,
}

/// What a streaming reply writes to; `send` is false once the browser has gone.
pub struct Sender {
    tx: mpsc::Sender<Bytes>,
}

impl Sender {
    pub fn send(&self, data: impl Into<Bytes>) -> bool {
        self.tx.blocking_send(data.into()).is_ok()
    }
    /// One server-sent event: `data: <json>\n\n`.
    pub fn event(&self, data: &Value) -> bool {
        let mut s = String::from("data: ");
        s.push_str(&crate::pyjson::dumps(data));
        s.push_str("\n\n");
        self.send(s)
    }
    /// A named event: `event: <name>\ndata: <json>\n\n`.
    pub fn named_event(&self, name: &str, data: &Value) -> bool {
        self.send(format!("event: {}\ndata: {}\n\n", name, crate::pyjson::dumps(data)))
    }
    /// The browser has gone (nothing more will be read).
    pub fn closed(&self) -> bool {
        self.tx.is_closed()
    }
}

impl Resp {
    pub fn new(status: u16) -> Resp {
        Resp { status, headers: vec![], body: Body::Bytes(Bytes::new()) }
    }

    pub fn header(mut self, k: &str, v: impl Into<String>) -> Resp {
        self.headers.push((k.to_string(), v.into()));
        self
    }

    /// Replaces a header if set.
    pub fn set_header(mut self, k: &str, v: impl Into<String>) -> Resp {
        let kl = k.to_ascii_lowercase();
        self.headers.retain(|(a, _)| a.to_ascii_lowercase() != kl);
        self.headers.push((k.to_string(), v.into()));
        self
    }

    pub fn body(mut self, b: impl Into<Bytes>) -> Resp {
        self.body = Body::Bytes(b.into());
        self
    }

    /// The parts' usual `_send(body, ctype, status)`: Content-Type,
    /// `Cache-Control: no-store`, `Access-Control-Allow-Origin: *`.
    pub fn send(body: impl Into<Bytes>, ctype: &str, status: u16) -> Resp {
        Resp::new(status)
            .header("Content-Type", ctype)
            .header("Cache-Control", "no-store")
            .header("Access-Control-Allow-Origin", "*")
            .body(body)
    }

    /// `_json(data)`: `json.dumps(data)`, 200.
    pub fn json(v: &Value) -> Resp {
        Resp::send(crate::pyjson::dumps(v), "application/json", 200)
    }

    /// `_json(data, status)`.
    pub fn json_status(v: &Value, status: u16) -> Resp {
        Resp::send(crate::pyjson::dumps(v), "application/json", status)
    }

    /// `{"error": message}` with a status.
    pub fn error(message: impl Into<String>, status: u16) -> Resp {
        Resp::json_status(&serde_json::json!({"error": message.into()}), status)
    }

    /// `{"error": "not found"}`, 404.
    pub fn not_found() -> Resp {
        Resp::error("not found", 404)
    }

    pub fn text(s: impl Into<String>, ctype: &str) -> Resp {
        Resp::send(s.into(), ctype, 200)
    }

    pub fn html(s: impl Into<String>) -> Resp {
        Resp::send(s.into(), "text/html; charset=utf-8", 200)
    }

    pub fn bytes(b: impl Into<Bytes>, ctype: &str) -> Resp {
        Resp::send(b, ctype, 200)
    }

    /// 302 to `location`.
    pub fn redirect(location: &str) -> Resp {
        Resp::new(302).header("Location", location)
    }

    /// The parts' `do_OPTIONS`: 204 with CORS headers.
    pub fn options() -> Resp {
        Resp::new(204)
            .header("Access-Control-Allow-Origin", "*")
            .header("Access-Control-Allow-Methods", "GET, POST, OPTIONS")
            .header("Access-Control-Allow-Headers", "Content-Type")
    }

    /// The file at `path` with its type (`mimetypes.guess_type`), or a JSON 404.
    pub fn file(path: &Path) -> Resp {
        match std::fs::read(path) {
            Ok(b) => Resp::send(b, &mime_for(path), 200),
            Err(_) => Resp::not_found(),
        }
    }

    /// The file at `path`, honouring a `Range:` header (videos seek in the
    /// browser), else the whole file.
    pub fn file_ranged(path: &Path, req: &Req) -> Resp {
        let Ok(meta) = std::fs::metadata(path) else { return Resp::not_found() };
        let len = meta.len();
        let ctype = mime_for(path);
        if let Some(r) = req.header("range") {
            if let Some((a, b)) = parse_range(r, len) {
                use std::io::{Read, Seek, SeekFrom};
                let Ok(mut f) = std::fs::File::open(path) else { return Resp::not_found() };
                let mut buf = vec![0u8; (b - a + 1) as usize];
                if f.seek(SeekFrom::Start(a)).is_ok() && f.read_exact(&mut buf).is_ok() {
                    return Resp::send(buf, &ctype, 206)
                        .header("Content-Range", format!("bytes {}-{}/{}", a, b, len))
                        .header("Accept-Ranges", "bytes");
                }
                return Resp::new(416).header("Content-Range", format!("bytes */{}", len));
            }
        }
        match std::fs::read(path) {
            Ok(b) => Resp::send(b, &ctype, 200).header("Accept-Ranges", "bytes"),
            Err(_) => Resp::not_found(),
        }
    }

    /// The URL path `rel` under `base` (climbing out refused), or a JSON 404.
    pub fn file_or_404(base: &Path, rel: &str) -> Resp {
        match crate::paths::safe_join(base, &crate::util::unquote(rel)) {
            Some(p) => Resp::file(&p),
            None => Resp::not_found(),
        }
    }

    /// A reply written bit by bit from its own thread: `f` runs until it
    /// returns (or the browser goes: then `send` gives false).
    pub fn stream(status: u16, ctype: &str, f: impl FnOnce(Sender) + Send + 'static) -> Resp {
        let (tx, rx) = mpsc::channel::<Bytes>(16);
        std::thread::Builder::new()
            .name("scc-stream".into())
            .spawn(move || f(Sender { tx }))
            .expect("thread");
        Resp {
            status,
            headers: vec![
                ("Content-Type".into(), ctype.into()),
                ("Cache-Control".into(), "no-store".into()),
                ("Access-Control-Allow-Origin".into(), "*".into()),
            ],
            body: Body::Stream(rx),
        }
    }

    /// Server-sent events (`text/event-stream`, `Connection: close`), written
    /// by `f` with [`Sender::event`]. Starts with `retry: 1000`.
    pub fn sse(f: impl FnOnce(Sender) + Send + 'static) -> Resp {
        Resp::stream(200, "text/event-stream", move |tx| {
            if tx.send("retry: 1000\n\n") {
                f(tx)
            }
        })
        .header("Connection", "close")
        .header("X-Accel-Buffering", "no")
    }
}

fn parse_range(h: &str, len: u64) -> Option<(u64, u64)> {
    let r = h.strip_prefix("bytes=")?.split(',').next()?.trim();
    let (a, b) = r.split_once('-')?;
    if len == 0 {
        return None;
    }
    let (start, end) = if a.is_empty() {
        let n: u64 = b.parse().ok()?;
        (len.saturating_sub(n), len - 1)
    } else {
        let s: u64 = a.parse().ok()?;
        let e: u64 = if b.is_empty() { len - 1 } else { b.parse::<u64>().ok()?.min(len - 1) };
        (s, e)
    };
    if start > end || start >= len {
        return None;
    }
    Some((start, end))
}

/// `mimetypes.guess_type(path)[0] or "application/octet-stream"`, with the
/// types the Python parts add (fonts, svg).
pub fn mime_for(path: &Path) -> String {
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    mime_for_ext(&ext).to_string()
}

pub fn mime_for_ext(ext: &str) -> &'static str {
    match ext {
        "html" | "htm" => "text/html",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "json" | "map" => "application/json",
        "txt" | "log" => "text/plain",
        "csv" => "text/csv",
        "xml" => "text/xml",
        "png" => "image/png",
        "jpg" | "jpeg" | "jpe" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/vnd.microsoft.icon",
        "svg" => "image/svg+xml",
        "avif" => "image/avif",
        "tif" | "tiff" => "image/tiff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "mp3" => "audio/mpeg",
        "wav" => "audio/x-wav",
        "ogg" => "audio/ogg",
        "m4a" => "audio/mp4",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

pub type Handler = Arc<dyn Fn(Req) -> Resp + Send + Sync>;

/// A running server; stops when [`Server::stop`] is called or it's dropped.
pub struct Server {
    pub port: u16,
    pub addr: SocketAddr,
    stop: watch::Sender<bool>,
}

impl Server {
    pub fn stop(&self) {
        let _ = self.stop.send(true);
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

fn bind(host: &str, port: u16) -> io::Result<std::net::TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};
    let host = if host.is_empty() { "0.0.0.0" } else { host };
    let addr: SocketAddr = format!("{}:{}", host, port)
        .parse()
        .or_else(|_| format!("[{}]:{}", host, port).parse())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, format!("{}: {}", host, e)))?;
    let sock = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    // (POSIX: restart without waiting out TIME_WAIT. Not on Windows, where
    // SO_REUSEADDR would let two programs share the port.)
    #[cfg(not(windows))]
    sock.set_reuse_address(true)?;
    sock.bind(&addr.into())?;
    sock.listen(128)?;
    sock.set_nonblocking(true)?;
    Ok(sock.into())
}

/// Starts a server on `host:port` (port 0: any free port). Fails at once
/// when the port is taken (`io::ErrorKind::AddrInUse`).
pub fn serve(host: &str, port: u16, handler: Handler) -> io::Result<Server> {
    serve_inner(host, port, handler, None)
}

/// The same over https with a PEM certificate and key.
pub fn serve_tls(host: &str, port: u16, cert: &Path, key: &Path, handler: Handler) -> io::Result<Server> {
    let cfg = tls_config(cert, key)?;
    serve_inner(host, port, handler, Some(cfg))
}

fn tls_config(cert: &Path, key: &Path) -> io::Result<Arc<tokio_rustls::rustls::ServerConfig>> {
    use tokio_rustls::rustls;
    let certs: Vec<_> = rustls_pemfile::certs(&mut io::BufReader::new(std::fs::File::open(cert)?))
        .collect::<Result<_, _>>()?;
    let key = rustls_pemfile::private_key(&mut io::BufReader::new(std::fs::File::open(key)?))?
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no private key in the key file"))?;
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    Ok(Arc::new(cfg))
}

fn serve_inner(
    host: &str,
    port: u16,
    handler: Handler,
    tls: Option<Arc<tokio_rustls::rustls::ServerConfig>>,
) -> io::Result<Server> {
    let std_listener = bind(host, port)?;
    let addr = std_listener.local_addr()?;
    let (stop_tx, stop_rx) = watch::channel(false);
    let rt = crate::rt();
    let listener = {
        let _g = rt.enter();
        tokio::net::TcpListener::from_std(std_listener)?
    };
    let acceptor = tls.map(tokio_rustls::TlsAcceptor::from);
    rt.spawn(accept_loop(listener, handler, stop_rx, acceptor, addr.port()));
    Ok(Server { port: addr.port(), addr, stop: stop_tx })
}

async fn accept_loop(
    listener: tokio::net::TcpListener,
    handler: Handler,
    mut stop: watch::Receiver<bool>,
    acceptor: Option<tokio_rustls::TlsAcceptor>,
    port: u16,
) {
    loop {
        let (sock, peer) = tokio::select! {
            r = listener.accept() => match r {
                Ok(x) => x,
                Err(_) => { tokio::time::sleep(std::time::Duration::from_millis(20)).await; continue; }
            },
            _ = stop.changed() => break,
        };
        let _ = sock.set_nodelay(true);
        let h = handler.clone();
        let stop2 = stop.clone();
        match &acceptor {
            None => {
                tokio::spawn(serve_conn(TokioIo::new(sock), peer, h, stop2, port, false));
            }
            Some(acc) => {
                let acc = acc.clone();
                tokio::spawn(async move {
                    if let Ok(Ok(tls)) =
                        tokio::time::timeout(std::time::Duration::from_secs(10), acc.accept(sock)).await
                    {
                        serve_conn(TokioIo::new(tls), peer, h, stop2, port, true).await;
                    }
                });
            }
        }
    }
}

async fn serve_conn<I>(io: I, peer: SocketAddr, h: Handler, mut stop: watch::Receiver<bool>, port: u16, tls: bool)
where
    I: hyper::rt::Read + hyper::rt::Write + Unpin + Send + 'static,
{
    let client = match peer.ip() {
        std::net::IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => v6.to_string(),
        },
        ip => ip.to_string(),
    };
    let svc = service_fn(move |r: hyper::Request<Incoming>| {
        let h = h.clone();
        let client = client.clone();
        async move { Ok::<_, Infallible>(handle(r, h, client, port, tls).await) }
    });
    let conn = http1::Builder::new().title_case_headers(true).keep_alive(true).serve_connection(io, svc);
    tokio::pin!(conn);
    tokio::select! {
        _ = conn.as_mut() => {},
        _ = stop.changed() => { conn.as_mut().graceful_shutdown(); let _ = tokio::time::timeout(std::time::Duration::from_secs(2), conn).await; },
    }
}

type RespBody = BoxBody<Bytes, Infallible>;

async fn handle(r: hyper::Request<Incoming>, h: Handler, client: String, port: u16, tls: bool) -> hyper::Response<RespBody> {
    let (parts, body) = r.into_parts();
    let body = match body.collect().await {
        Ok(b) => b.to_bytes(),
        // (cut off part way: never handled as if it were an empty request,
        // which a save would take as "save nothing")
        Err(_) => return to_hyper(Resp::error("The request was cut off before it all arrived", 400)),
    };
    let target = parts.uri.path_and_query().map(|p| p.as_str().to_string()).unwrap_or_else(|| "/".into());
    let (path, query) = split_target(&target);
    let headers = parts
        .headers
        .iter()
        .map(|(k, v)| (k.as_str().to_ascii_lowercase(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
        .collect();
    let req = Req { method: parts.method.as_str().to_string(), target, path, query, headers, client, body, port, tls };
    let resp = match tokio::task::spawn_blocking(move || {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| h(req)))
    })
    .await
    {
        Ok(Ok(r)) => r,
        Ok(Err(p)) => {
            Resp::error(crate::guard::message(p.as_ref()), 500)
        }
        Err(_) => Resp::error("internal error", 500),
    };
    to_hyper(resp)
}

fn to_hyper(resp: Resp) -> hyper::Response<RespBody> {
    let mut b = hyper::Response::builder().status(resp.status);
    // (a whole body's length is hyper's to say; a stream keeps the one given,
    // so a big file goes out with its length, not chunked)
    let streamed = matches!(resp.body, Body::Stream(_));
    for (k, v) in &resp.headers {
        if k.eq_ignore_ascii_case("content-length") && !streamed {
            continue;
        }
        b = b.header(k.as_str(), v.as_str());
    }
    let body: RespBody = match resp.body {
        Body::Bytes(bytes) => Full::new(bytes).boxed(),
        Body::Stream(rx) => {
            let s = stream::unfold(rx, |mut rx| async move {
                rx.recv().await.map(|b| (Ok::<_, Infallible>(Frame::data(b)), rx))
            });
            StreamBody::new(s).boxed()
        }
    };
    b.body(body).unwrap_or_else(|_| hyper::Response::new(Full::new(Bytes::from_static(b"bad reply")).boxed()))
}

/// The resources a reply came from, for a part's `web_file`.
pub fn web_file(web: &Path, rel: &str) -> Option<PathBuf> {
    crate::paths::safe_join(web, rel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn serves_json_files_streams() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.html"), "<p>hi</p>").unwrap();
        let web = d.path().to_path_buf();
        let h: Handler = Arc::new(move |req: Req| match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/api/state") => Resp::json(&json!({"q": req.q("x"), "local": req.is_local()})),
            ("POST", "/api/echo") => match req.json() {
                Ok(v) => Resp::json(&v),
                Err(e) => Resp::error(e, 400),
            },
            ("GET", "/api/stream") => Resp::sse(|tx| {
                for i in 0..3 {
                    if !tx.event(&json!({"i": i})) {
                        return;
                    }
                }
            }),
            ("GET", "/panic") => panic!("boom"),
            ("GET", p) => Resp::file_or_404(&web, p),
            _ => Resp::not_found(),
        });
        let s = serve("127.0.0.1", 0, h).unwrap();
        let base = format!("http://127.0.0.1:{}", s.port);
        let r: String = ureq::get(&format!("{}/api/state?x=1&x=2", base)).call().unwrap().body_mut().read_to_string().unwrap();
        assert_eq!(r, r#"{"q": "1", "local": true}"#);
        let r = ureq::post(&format!("{}/api/echo", base)).send("").unwrap().body_mut().read_to_string().unwrap();
        assert_eq!(r, "{}");
        let mut resp = ureq::get(&format!("{}/a.html", base)).call().unwrap();
        assert_eq!(resp.headers().get("content-type").unwrap(), "text/html");
        assert_eq!(resp.body_mut().read_to_string().unwrap(), "<p>hi</p>");
        let r = ureq::get(&format!("{}/api/stream", base)).call().unwrap().body_mut().read_to_string().unwrap();
        assert_eq!(r, "retry: 1000\n\ndata: {\"i\": 0}\n\ndata: {\"i\": 1}\n\ndata: {\"i\": 2}\n\n");
        let e = ureq::get(&format!("{}/../etc/passwd", base)).call();
        assert!(e.is_err());
        let e = ureq::get(&format!("{}/panic", base)).call();
        assert!(e.is_err());
        // port taken
        assert_eq!(serve("127.0.0.1", s.port, Arc::new(|_| Resp::not_found())).err().unwrap().kind(), io::ErrorKind::AddrInUse);
        s.stop();
    }

    /// A save cut off part way (the page closed, the network dropped) isn't
    /// handled as an empty one, which would save "nothing".
    #[test]
    fn a_cut_off_request_is_never_handled() {
        use std::io::{Read, Write};
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = calls.clone();
        let h: Handler = Arc::new(move |_| {
            n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Resp::json(&json!({}))
        });
        let s = serve("127.0.0.1", 0, h).unwrap();
        for sent in ["", "{\"teams\": [{\"name\": \"Al"] {
            let mut c = std::net::TcpStream::connect(("127.0.0.1", s.port)).unwrap();
            write!(c, "POST /api/teams HTTP/1.1\r\nHost: x\r\nContent-Length: 5000\r\n\r\n{}", sent).unwrap();
            c.shutdown(std::net::Shutdown::Write).unwrap();
            let mut reply = String::new();
            let _ = c.read_to_string(&mut reply);
            assert!(!reply.starts_with("HTTP/1.1 200"), "{reply}");
        }
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        s.stop();
    }
}
