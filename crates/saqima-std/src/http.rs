//! HTTP/1.1 client and server helpers mirroring the compiled `http` module.
//!
//! TLS and WebSockets are not implemented; capability functions report that
//! explicitly.

use std::io::{BufRead, BufReader, Read, Write};

use crate::crypto;
use crate::encoding::{base64_encode, Bytes};

/// A parsed HTTP URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub path: String,
    pub query: String,
}

pub fn url_parse(value: &str) -> Option<Url> {
    Url::parse(value)
}

impl Url {
    pub fn parse(value: &str) -> Option<Self> {
        let (scheme, rest) = value.split_once("://")?;
        if scheme.is_empty() {
            return None;
        }
        let (authority, path_and_query) = match rest.find('/') {
            Some(index) => (&rest[..index], &rest[index..]),
            None => (rest, "/"),
        };
        let (path, query) = match path_and_query.split_once('?') {
            Some((path, query)) => (path, query),
            None => (path_and_query, ""),
        };
        let default_port = if scheme == "https" { 443 } else { 80 };
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) => {
                if host.is_empty() || port.is_empty() {
                    return None;
                }
                (host, port.parse().ok()?)
            }
            None => (authority, default_port),
        };
        if host.is_empty() {
            return None;
        }
        Some(Self {
            scheme: scheme.to_string(),
            host: host.to_string(),
            port,
            path: path.to_string(),
            query: query.to_string(),
        })
    }

    pub fn target(&self) -> String {
        if self.query.is_empty() {
            self.path.clone()
        } else {
            format!("{}?{}", self.path, self.query)
        }
    }

    pub fn is_https(&self) -> bool {
        self.scheme == "https"
    }
}

/// Build an `http://host:port/path` URL.
pub fn url_build(host: &str, port: u16, path: &str) -> String {
    format!("http://{host}:{port}{path}")
}

/// A parsed HTTP response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: i32,
    pub headers: String,
    pub body: String,
}

impl HttpResponse {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn is_error(&self) -> bool {
        self.status >= 400 || self.status == 0
    }
}

fn response_error(message: &str) -> HttpResponse {
    HttpResponse {
        status: 0,
        headers: String::new(),
        body: message.to_string(),
    }
}

fn read_chunked_body<R: BufRead>(reader: &mut R) -> std::io::Result<String> {
    let mut output = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let size_text = line.trim().split(';').next().unwrap_or("");
        let size = usize::from_str_radix(size_text, 16).unwrap_or(0);
        if size == 0 {
            loop {
                let mut trailer = String::new();
                if reader.read_line(&mut trailer)? == 0 || trailer == "\r\n" || trailer == "\n" {
                    break;
                }
            }
            break;
        }
        let mut chunk = vec![0u8; size];
        reader.read_exact(&mut chunk)?;
        output.extend_from_slice(&chunk);
        let mut separator = [0u8; 2];
        reader.read_exact(&mut separator)?;
    }
    Ok(String::from_utf8_lossy(&output).into_owned())
}

/// Issue an HTTP/1.1 request with optional newline-separated extra headers.
pub fn http_request(
    method: &str,
    url_text: &str,
    extra_headers: &str,
    request_body: &str,
) -> HttpResponse {
    if url_text.starts_with("https://") {
        return https_request(method, url_text, extra_headers, request_body)
            .unwrap_or_else(|| response_error("TLS request failed"));
    }
    let Some(url) = Url::parse(url_text) else {
        return response_error("invalid URL");
    };
    let mut stream = match std::net::TcpStream::connect((url.host.as_str(), url.port)) {
        Ok(stream) => stream,
        Err(_) => return response_error("connection failed"),
    };
    let mut request = format!(
        "{} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
        method,
        url.target(),
        url.host
    );
    for header in extra_headers.lines().filter(|line| !line.is_empty()) {
        request.push_str(header);
        request.push_str("\r\n");
    }
    if !request_body.is_empty() {
        request.push_str(&format!("Content-Length: {}\r\n", request_body.len()));
    }
    request.push_str("\r\n");
    if stream.write_all(request.as_bytes()).is_err()
        || stream.write_all(request_body.as_bytes()).is_err()
        || stream.flush().is_err()
    {
        return response_error("write failed");
    }
    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    if reader.read_line(&mut status_line).is_err() || status_line.is_empty() {
        return response_error("no response");
    }
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<i32>().ok())
        .unwrap_or(0);
    let mut headers = String::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() || line == "\r\n" || line == "\n" {
            break;
        }
        headers.push_str(line.trim_end());
        headers.push('\n');
    }
    let body = if header_value(&headers, "Transfer-Encoding")
        .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"))
    {
        read_chunked_body(&mut reader).unwrap_or_default()
    } else if let Some(length) =
        header_value(&headers, "Content-Length").and_then(|value| value.parse::<usize>().ok())
    {
        let mut body = vec![0u8; length];
        if reader.read_exact(&mut body).is_err() {
            return response_error("body read failed");
        }
        String::from_utf8_lossy(&body).into_owned()
    } else {
        let mut body = String::new();
        if reader.read_to_string(&mut body).is_err() {
            return response_error("body read failed");
        }
        body
    };
    HttpResponse {
        status,
        headers,
        body,
    }
}

/// Issue a GET request. HTTPS uses the `ureq` TLS backend.
pub fn http_get(url_text: &str) -> HttpResponse {
    http_request("GET", url_text, "", "")
}

/// Issue a POST request with a body.
pub fn http_post(url_text: &str, content_type: &str, body: &str) -> HttpResponse {
    http_request(
        "POST",
        url_text,
        &format!("Content-Type: {content_type}"),
        body,
    )
}

/// A parsed HTTP request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub headers: String,
    pub body: String,
}

impl HttpRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        header_value(&self.headers, name)
    }
}

/// A listening HTTP server.
#[derive(Debug)]
pub struct HttpServer {
    listener: std::net::TcpListener,
}

pub fn server_bind(host: &str, port: u16) -> std::io::Result<HttpServer> {
    std::net::TcpListener::bind((host, port)).map(|listener| HttpServer { listener })
}

impl HttpServer {
    pub fn port(&self) -> u16 {
        self.listener
            .local_addr()
            .map(|value| value.port())
            .unwrap_or(0)
    }

    pub fn accept(&self) -> std::io::Result<HttpConnection> {
        let (stream, _) = self.listener.accept()?;
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut first = String::new();
        reader.read_line(&mut first)?;
        let mut parts = first.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let path = parts.next().unwrap_or("").to_string();
        let mut headers = String::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 || line == "\r\n" || line == "\n" {
                break;
            }
            headers.push_str(line.trim_end());
            headers.push('\n');
        }
        let body = if header_value(&headers, "Transfer-Encoding")
            .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"))
        {
            read_chunked_body(&mut reader)?
        } else {
            let length = header_value(&headers, "Content-Length")
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(0);
            let mut body = vec![0u8; length];
            reader.read_exact(&mut body)?;
            String::from_utf8_lossy(&body).into_owned()
        };
        Ok(HttpConnection {
            request: HttpRequest {
                method,
                path,
                headers,
                body,
            },
            stream,
        })
    }
}

/// An accepted HTTP connection.
#[derive(Debug)]
pub struct HttpConnection {
    pub request: HttpRequest,
    stream: std::net::TcpStream,
}

impl HttpConnection {
    pub fn respond(&mut self, status: i32, content_type: &str, body: &str) -> std::io::Result<()> {
        let head = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            status,
            status_text(status),
            content_type,
            body.len(),
        );
        self.stream.write_all(head.as_bytes())?;
        self.stream.write_all(body.as_bytes())?;
        self.stream.flush()
    }
}

fn status_text(status: i32) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        400 => "Bad Request",
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "Unknown",
    }
}

/// HTTPS is available through the `ureq` TLS backend.
pub fn tls_supported() -> bool {
    true
}

/// Issue an HTTPS request through `ureq`.
pub fn https_request(
    method: &str,
    url: &str,
    extra_headers: &str,
    body: &str,
) -> Option<HttpResponse> {
    let mut request = ureq::request(method, url);
    for header in extra_headers.lines().filter(|line| !line.is_empty()) {
        if let Some((name, value)) = header.split_once(':') {
            request = request.set(name.trim(), value.trim());
        }
    }
    let result = if body.is_empty() {
        request.call()
    } else {
        request.send_string(body)
    };
    let response = match result {
        Ok(response) => response,
        Err(ureq::Error::Status(_, response)) => response,
        Err(ureq::Error::Transport(_)) => return None,
    };
    let status = response.status() as i32;
    let mut headers = String::new();
    for name in response.headers_names() {
        for value in response.all(&name) {
            headers.push_str(&format!("{name}: {value}\n"));
        }
    }
    let body = response.into_string().ok()?;
    Some(HttpResponse {
        status,
        headers,
        body,
    })
}

/// Issue an HTTPS GET through `ureq`.
pub fn https_get(url: &str) -> Option<HttpResponse> {
    https_request("GET", url, "", "")
}

fn header_value<'a>(headers: &'a str, name: &str) -> Option<&'a str> {
    for line in headers.lines() {
        if let Some((key, value)) = line.split_once(':') {
            if key.trim().eq_ignore_ascii_case(name) {
                return Some(value.trim());
            }
        }
    }
    None
}

/// Compute a WebSocket `Sec-WebSocket-Accept` value.
pub fn websocket_accept_key(key: &str) -> Option<String> {
    let input = Bytes::from_string(&format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11"));
    Some(base64_encode(&crypto::sha1(&input)))
}

/// One decoded WebSocket frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSocketFrame {
    pub opcode: u8,
    pub payload: Vec<u8>,
}

/// A WebSocket connection.
#[derive(Debug)]
pub struct WebSocket {
    reader: BufReader<std::net::TcpStream>,
    writer: std::net::TcpStream,
    client_side: bool,
    pending: Vec<u8>,
}

impl WebSocket {
    fn fill_pending(&mut self, count: usize) -> std::io::Result<()> {
        while self.pending.len() < count {
            let mut buffer = [0u8; 1024];
            let read = self.reader.read(&mut buffer)?;
            if read == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "websocket closed",
                ));
            }
            self.pending.extend_from_slice(&buffer[..read]);
        }
        Ok(())
    }

    fn take_prefix(&mut self, count: usize) -> Vec<u8> {
        let output = self.pending[..count].to_vec();
        self.pending.drain(..count);
        output
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x80 | opcode);
        let mask_flag = if self.client_side { 0x80 } else { 0 };
        if payload.len() <= 125 {
            frame.push(mask_flag | payload.len() as u8);
        } else if payload.len() <= 65_535 {
            frame.push(mask_flag | 126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            frame.push(mask_flag | 127);
            frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        if self.client_side {
            let mask = crypto::random_bytes(4);
            frame.extend_from_slice(mask.as_slice());
            for (index, byte) in payload.iter().enumerate() {
                frame.push(byte ^ mask.as_slice()[index % 4]);
            }
        } else {
            frame.extend_from_slice(payload);
        }
        self.writer.write_all(&frame)?;
        self.writer.flush()
    }

    pub fn send_text(&mut self, text: &str) -> std::io::Result<()> {
        self.send_frame(1, text.as_bytes())
    }

    pub fn send_binary(&mut self, payload: &[u8]) -> std::io::Result<()> {
        self.send_frame(2, payload)
    }

    pub fn send_ping(&mut self, payload: &[u8]) -> std::io::Result<()> {
        self.send_frame(9, payload)
    }

    pub fn send_pong(&mut self, payload: &[u8]) -> std::io::Result<()> {
        self.send_frame(10, payload)
    }

    pub fn read_frame(&mut self) -> std::io::Result<WebSocketFrame> {
        self.fill_pending(2)?;
        let header = self.take_prefix(2);
        let opcode = header[0] & 0x0F;
        let masked = header[1] & 0x80 != 0;
        let mut length = usize::from(header[1] & 0x7F);
        if length == 126 {
            self.fill_pending(2)?;
            let extended = self.take_prefix(2);
            length = usize::from(u16::from_be_bytes([extended[0], extended[1]]));
        } else if length == 127 {
            self.fill_pending(8)?;
            let extended = self.take_prefix(8);
            length = u64::from_be_bytes([
                extended[0],
                extended[1],
                extended[2],
                extended[3],
                extended[4],
                extended[5],
                extended[6],
                extended[7],
            ]) as usize;
        }
        let mut mask = [0u8; 4];
        if masked {
            self.fill_pending(4)?;
            mask.copy_from_slice(&self.take_prefix(4));
        }
        self.fill_pending(length)?;
        let mut payload = self.take_prefix(length);
        if masked {
            for (index, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[index % 4];
            }
        }
        Ok(WebSocketFrame { opcode, payload })
    }

    pub fn read_text(&mut self) -> std::io::Result<Option<String>> {
        loop {
            let frame = self.read_frame()?;
            match frame.opcode {
                1 => {
                    return Ok(Some(String::from_utf8_lossy(&frame.payload).into_owned()));
                }
                8 => return Ok(None),
                9 => self.send_frame(10, &frame.payload)?,
                _ => {}
            }
        }
    }

    pub fn close(&mut self) -> std::io::Result<()> {
        self.send_frame(8, &1000u16.to_be_bytes())
    }
}

impl HttpConnection {
    /// Upgrade an accepted HTTP connection to a WebSocket.
    pub fn upgrade_websocket(self) -> Option<WebSocket> {
        let key = header_value(&self.request.headers, "Sec-WebSocket-Key")?;
        let accept = websocket_accept_key(key)?;
        let writer = self.stream.try_clone().ok()?;
        let reader = BufReader::new(self.stream);
        let response = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
            accept
        );
        let mut writer = writer;
        writer.write_all(response.as_bytes()).ok()?;
        writer.flush().ok()?;
        Some(WebSocket {
            reader,
            writer,
            client_side: false,
            pending: Vec::new(),
        })
    }
}

fn read_http_line(reader: &mut BufReader<std::net::TcpStream>) -> std::io::Result<String> {
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "connection closed",
        ));
    }
    while line.ends_with('\n') || line.ends_with('\r') {
        line.pop();
    }
    Ok(line)
}

/// Connect to a `ws://host:port/path` endpoint.
pub fn websocket_connect(host: &str, port: u16, path: &str) -> std::io::Result<WebSocket> {
    let stream = std::net::TcpStream::connect((host, port))?;
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    let key = base64_encode(&crypto::random_bytes(16));
    let expected =
        websocket_accept_key(&key).ok_or_else(|| std::io::Error::other("websocket accept key"))?;
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    writer.write_all(request.as_bytes())?;
    writer.flush()?;
    let status = read_http_line(&mut reader)?;
    if !status.contains("101") {
        return Err(std::io::Error::other("websocket upgrade rejected"));
    }
    let mut headers = String::new();
    loop {
        let line = read_http_line(&mut reader)?;
        if line.is_empty() {
            break;
        }
        headers.push_str(&line);
        headers.push('\n');
    }
    let received = header_value(&headers, "Sec-WebSocket-Accept").unwrap_or("");
    if received != expected {
        return Err(std::io::Error::other("websocket accept mismatch"));
    }
    Ok(WebSocket {
        reader,
        writer,
        client_side: true,
        pending: Vec::new(),
    })
}

pub fn websocket_supported() -> bool {
    true
}

pub fn http_supported() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_parse_and_build() {
        let url = Url::parse("http://example.com:8080/a/b?q=1").unwrap();
        assert_eq!(url.scheme, "http");
        assert_eq!(url.host, "example.com");
        assert_eq!(url.port, 8080);
        assert_eq!(url.path, "/a/b");
        assert_eq!(url.query, "q=1");
        assert_eq!(url.target(), "/a/b?q=1");
        assert_eq!(
            url_build("127.0.0.1", 8080, "/hello"),
            "http://127.0.0.1:8080/hello"
        );
        assert!(Url::parse("not a url").is_none());
    }

    #[test]
    fn client_and_server_talk() {
        let server = server_bind("127.0.0.1", 0).unwrap();
        let port = server.port();
        let handle = std::thread::spawn(move || {
            let mut connection = server.accept().unwrap();
            assert_eq!(connection.request.method, "GET");
            assert_eq!(connection.request.path, "/hello?x=1");
            connection.respond(200, "text/plain", "pong").unwrap();
        });
        let response = http_get(&url_build("127.0.0.1", port, "/hello?x=1"));
        handle.join().unwrap();
        assert!(response.is_success());
        assert_eq!(response.status, 200);
        assert_eq!(response.body, "pong");
        assert!(tls_supported());
        assert!(websocket_supported());
        assert!(http_supported());
    }

    #[test]
    fn post_body_is_forwarded_and_response_body_is_exact() {
        let server = server_bind("127.0.0.1", 0).unwrap();
        let port = server.port();
        let handle = std::thread::spawn(move || {
            let mut connection = server.accept().unwrap();
            assert_eq!(connection.request.method, "POST");
            assert_eq!(connection.request.body, "request body");
            assert_eq!(
                connection.request.header("Content-Type"),
                Some("text/plain")
            );
            connection
                .respond(201, "text/plain", " leading and trailing ")
                .unwrap();
        });
        let response = http_post(
            &url_build("127.0.0.1", port, "/submit"),
            "text/plain",
            "request body",
        );
        handle.join().unwrap();
        assert_eq!(response.status, 201);
        assert_eq!(response.body, " leading and trailing ");
    }

    #[test]
    fn websocket_handshake_and_frames_round_trip() {
        let server = server_bind("127.0.0.1", 0).unwrap();
        let port = server.port();
        let handle = std::thread::spawn(move || {
            let connection = server.accept().unwrap();
            let mut websocket = connection.upgrade_websocket().unwrap();
            assert_eq!(websocket.read_text().unwrap().as_deref(), Some("ping"));
            websocket.send_text("pong").unwrap();
            websocket.close().unwrap();
        });
        let mut websocket = websocket_connect("127.0.0.1", port, "/chat").unwrap();
        websocket.send_text("ping").unwrap();
        assert_eq!(websocket.read_text().unwrap().as_deref(), Some("pong"));
        handle.join().unwrap();
    }
}
