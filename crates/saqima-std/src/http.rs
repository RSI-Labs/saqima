//! HTTP/1.1 client and server helpers mirroring the compiled `http` module.
//!
//! TLS and WebSockets are not implemented; capability functions report that
//! explicitly.

use std::io::{BufRead, BufReader, Read, Write};

/// A parsed HTTP URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub path: String,
    pub query: String,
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
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) if !host.is_empty() => {
                let port = port.parse().ok()?;
                (host, port)
            }
            _ => (authority, if scheme == "https" { 443 } else { 80 }),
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

/// Issue a GET request. HTTPS returns status 0 with an explanatory body.
pub fn http_get(url_text: &str) -> HttpResponse {
    let Some(url) = Url::parse(url_text) else {
        return response_error("invalid URL");
    };
    if url.is_https() {
        return response_error("TLS is not supported in this standard-library revision");
    }
    let stream = match std::net::TcpStream::connect((url.host.as_str(), url.port)) {
        Ok(stream) => stream,
        Err(_) => return response_error("connection failed"),
    };
    let mut writer = match stream.try_clone() {
        Ok(writer) => writer,
        Err(_) => return response_error("connection failed"),
    };
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
        url.target(),
        url.host
    );
    if writer.write_all(request.as_bytes()).is_err() || writer.flush().is_err() {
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
    let mut body = String::new();
    if reader.read_to_string(&mut body).is_err() {
        return response_error("body read failed");
    }
    HttpResponse {
        status,
        headers,
        body: body.trim_end().to_string(),
    }
}

/// A parsed HTTP request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub headers: String,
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
        Ok(HttpConnection {
            request: HttpRequest {
                method,
                path,
                headers,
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
        let response = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}\n",
            status,
            status_text(status),
            content_type,
            body.len(),
            body
        );
        self.stream.write_all(response.as_bytes())?;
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

pub fn tls_supported() -> bool {
    false
}

pub fn https_get(_url: &str) -> Option<HttpResponse> {
    None
}

pub fn websocket_supported() -> bool {
    false
}

pub fn websocket_accept_key(_key: &str) -> Option<String> {
    None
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
        assert!(!tls_supported());
        assert!(!websocket_supported());
        assert!(http_supported());
    }
}
