//! Functional tests for IP, TCP, UDP, HTTP and WebSocket behavior.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener as StdTcpListener;
use std::time::Duration;

use saqima_std::http::{
    http_get, http_supported, server_bind, tls_supported, url_build, websocket_accept_key,
    websocket_connect, websocket_supported, HttpResponse, Url,
};
use saqima_std::net::{
    dns_lookup, dns_lookup_first, net_supported, socket_kind_name, tcp_bind, tcp_connect, udp_bind,
    IpAddr, SocketAddr, SocketKind,
};

#[test]
fn ip_addresses_parse_format_and_classify_private_ranges() {
    let address = IpAddr::parse("192.168.1.42").unwrap();
    assert_eq!(address.to_string(), "192.168.1.42");
    assert_eq!(address.to_std().to_string(), "192.168.1.42");
    assert!(address.is_private());
    for private in [
        "10.0.0.1",
        "172.16.0.1",
        "172.31.255.255",
        "192.168.0.1",
        "127.0.0.1",
    ] {
        assert!(IpAddr::parse(private).unwrap().is_private(), "{private}");
    }
    for public in ["8.8.8.8", "172.15.0.1", "172.32.0.1", "192.169.0.1"] {
        assert!(!IpAddr::parse(public).unwrap().is_private(), "{public}");
    }
    assert!(IpAddr::parse("999.1.2.3").is_none());
    assert!(IpAddr::parse("1.2.3").is_none());
    assert!(IpAddr::parse("1.2.3.4.5").is_none());
    assert_eq!(
        SocketAddr::new("localhost", 8080).to_string(),
        "localhost:8080"
    );
}

#[test]
fn dns_and_socket_kind_helpers_are_explicit() {
    assert!(!dns_lookup("localhost").is_empty());
    assert!(dns_lookup_first("localhost").is_some());
    assert!(dns_lookup("this-host-should-not-resolve.invalid").is_empty());
    assert_eq!(socket_kind_name(SocketKind::Tcp), "tcp");
    assert_eq!(socket_kind_name(SocketKind::Udp), "udp");
    assert!(net_supported());
}

#[test]
fn tcp_line_protocol_round_trips_multiple_messages() {
    let listener = tcp_bind("127.0.0.1", 0).unwrap();
    let port = listener.port();
    let server = std::thread::spawn(move || {
        let mut stream = listener.accept().unwrap();
        assert_eq!(stream.read_line().unwrap().line, "first");
        assert_eq!(stream.read_line().unwrap().line, "second");
        stream.write_line("ack-1").unwrap();
        stream.write_line("ack-2").unwrap();
    });
    let mut client = tcp_connect("127.0.0.1", port).unwrap();
    client.write_line("first").unwrap();
    client.write_line("second").unwrap();
    assert_eq!(client.read_line().unwrap().line, "ack-1");
    assert_eq!(client.read_line().unwrap().line, "ack-2");
    server.join().unwrap();
}

#[test]
fn tcp_binary_io_and_closed_status_are_observable() {
    let listener = tcp_bind("127.0.0.1", 0).unwrap();
    let port = listener.port();
    let server = std::thread::spawn(move || {
        let mut stream = listener.accept().unwrap();
        let data = stream.read_some(64).unwrap();
        assert_eq!(data, b"\x00\x01binary");
        stream.write_all_bytes(b"\xFF\xFEraw").unwrap();
        stream.shutdown_write().unwrap();
    });
    let mut client = tcp_connect("127.0.0.1", port).unwrap();
    client.write_all_bytes(b"\x00\x01binary").unwrap();
    let mut data = Vec::new();
    for _ in 0..10 {
        let chunk = client.read_some(32).unwrap();
        if chunk.is_empty() {
            break;
        }
        data.extend_from_slice(&chunk);
    }
    assert_eq!(data, b"\xFF\xFEraw");
    server.join().unwrap();
    let closed = client.read_line().unwrap();
    assert!(closed.is_closed());
    assert!(!closed.is_line());
}

#[test]
fn udp_datagram_round_trip_preserves_payload_and_peer() {
    let receiver = udp_bind("127.0.0.1", 0).unwrap();
    let sender = udp_bind("127.0.0.1", 0).unwrap();
    sender
        .send_to("127.0.0.1", receiver.port(), "datagram")
        .unwrap();
    let mut buffer = [0u8; 64];
    let packet = receiver.recv_from(&mut buffer).unwrap();
    assert!(packet.is_packet());
    assert_eq!(packet.line, "datagram");
    assert_eq!(packet.host, "127.0.0.1");
    assert!(packet.port > 0);
}

#[test]
fn http_url_parser_handles_ports_paths_queries_and_invalid_input() {
    let url = Url::parse("http://example.com:8080/a/b?q=1").unwrap();
    assert_eq!(url.scheme, "http");
    assert_eq!(url.host, "example.com");
    assert_eq!(url.port, 8080);
    assert_eq!(url.path, "/a/b");
    assert_eq!(url.query, "q=1");
    assert_eq!(url.target(), "/a/b?q=1");

    let default_http = Url::parse("http://example.com").unwrap();
    assert_eq!(default_http.port, 80);
    assert_eq!(default_http.path, "/");
    assert_eq!(default_http.target(), "/");
    let default_https = Url::parse("https://example.com").unwrap();
    assert_eq!(default_https.port, 443);
    assert!(default_https.is_https());
    let explicit = Url::parse("http://127.0.0.1:1234/path").unwrap();
    assert_eq!(explicit.port, 1234);
    assert!(Url::parse("not a url").is_none());
    assert!(Url::parse("http://").is_none());
    assert!(Url::parse("http://:8080/").is_none());
    assert!(Url::parse("http://example.com:not-a-port/").is_none());
    assert_eq!(
        url_build("127.0.0.1", 8080, "/hello"),
        "http://127.0.0.1:8080/hello"
    );
}

#[test]
fn http_client_and_server_exchange_status_headers_and_body() {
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
    assert_eq!(response.status, 200);
    assert!(response.is_success());
    assert!(!response.is_error());
    assert_eq!(response.body, "pong");
    assert!(response.headers.to_lowercase().contains("content-type"));
}

#[test]
fn http_errors_are_http_statuses_not_panics() {
    let server = server_bind("127.0.0.1", 0).unwrap();
    let port = server.port();
    let handle = std::thread::spawn(move || {
        let mut connection = server.accept().unwrap();
        connection.respond(404, "text/plain", "missing").unwrap();
    });
    let response = http_get(&url_build("127.0.0.1", port, "/missing"));
    handle.join().unwrap();
    assert_eq!(response.status, 404);
    assert!(response.is_error());
    assert!(!response.is_success());
    assert_eq!(response.body, "missing");

    let https = http_get("https://example.com/");
    assert_eq!(https.status, 0);
    assert!(https.is_error());
    assert!(https.body.contains("TLS"));
    assert!(!tls_supported());
    assert!(saqima_std::http::https_get("https://example.com/").is_none());
}

#[test]
fn http_connection_failure_returns_an_error_response() {
    let listener = StdTcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let response = http_get(&url_build("127.0.0.1", port, "/"));
    assert_eq!(response.status, 0);
    assert!(response.is_error());
    assert!(
        response.body.contains("connection") || response.body.contains("failed"),
        "{}",
        response.body
    );
}

#[test]
fn websocket_accept_key_matches_rfc6455_example() {
    assert_eq!(
        websocket_accept_key("dGhlIHNhbXBsZSBub25jZQ==").as_deref(),
        Some("s3pPLMBiTxaQ9kYGzzhZRbK+xOo=")
    );
    assert!(websocket_supported());
    assert!(http_supported());
}

#[test]
fn websocket_binary_ping_pong_and_close_round_trip() {
    let server = server_bind("127.0.0.1", 0).unwrap();
    let port = server.port();
    let handle = std::thread::spawn(move || {
        let connection = server.accept().unwrap();
        let mut websocket = connection.upgrade_websocket().unwrap();
        let frame = websocket.read_frame().unwrap();
        assert_eq!(frame.opcode, 2);
        assert_eq!(frame.payload, b"\x00\x01\x02");
        websocket.send_binary(b"\x03\x04").unwrap();
        let ping = websocket.read_frame().unwrap();
        assert_eq!(ping.opcode, 9);
        websocket.send_pong(&ping.payload).unwrap();
        websocket.close().unwrap();
    });
    let mut websocket = websocket_connect("127.0.0.1", port, "/binary").unwrap();
    websocket.send_binary(b"\x00\x01\x02").unwrap();
    let frame = websocket.read_frame().unwrap();
    assert_eq!(frame.opcode, 2);
    assert_eq!(frame.payload, b"\x03\x04");
    websocket.send_ping(b"alive").unwrap();
    let pong = websocket.read_frame().unwrap();
    assert_eq!(pong.opcode, 10);
    assert_eq!(pong.payload, b"alive");
    let close = websocket.read_frame().unwrap();
    assert_eq!(close.opcode, 8);
    handle.join().unwrap();
}

#[test]
fn websocket_text_and_close_sequence_are_stable() {
    let server = server_bind("127.0.0.1", 0).unwrap();
    let port = server.port();
    let handle = std::thread::spawn(move || {
        let connection = server.accept().unwrap();
        let mut websocket = connection.upgrade_websocket().unwrap();
        let text = websocket.read_text().unwrap();
        assert_eq!(text.as_deref(), Some("hello"));
        websocket.send_text("world").unwrap();
        websocket.close().unwrap();
    });
    let mut websocket = websocket_connect("127.0.0.1", port, "/chat").unwrap();
    websocket.send_text("hello").unwrap();
    assert_eq!(websocket.read_text().unwrap().as_deref(), Some("world"));
    assert_eq!(websocket.read_text().unwrap(), None);
    handle.join().unwrap();
}

#[test]
fn http_response_helpers_classify_success_and_error_statuses() {
    for status in [200, 201, 204, 299] {
        let response = HttpResponse {
            status,
            headers: String::new(),
            body: String::new(),
        };
        assert!(response.is_success(), "{status}");
        assert!(!response.is_error(), "{status}");
    }
    for status in [0, 400, 404, 500, 599] {
        let response = HttpResponse {
            status,
            headers: String::new(),
            body: String::new(),
        };
        assert!(response.is_error(), "{status}");
        assert!(!response.is_success(), "{status}");
    }
}

#[test]
fn localhost_tcp_connect_has_bounded_timeout_behavior() {
    let listener = tcp_bind("127.0.0.1", 0).unwrap();
    let port = listener.port();
    let handle = std::thread::spawn(move || {
        let stream = listener.accept().unwrap();
        std::thread::sleep(Duration::from_millis(20));
        drop(stream);
    });
    let mut client = tcp_connect("127.0.0.1", port).unwrap();
    let closed = client.read_line().unwrap();
    assert!(closed.is_closed());
    handle.join().unwrap();
}

#[test]
fn raw_tcp_server_can_serve_http_request_and_client_can_read_all() {
    let listener = StdTcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = String::new();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" || line.is_empty() {
                break;
            }
            request.push_str(&line);
        }
        assert!(request.starts_with("GET /raw HTTP/1.1"));
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 3\r\nConnection: close\r\n\r\nraw",
            )
            .unwrap();
    });
    let response = http_get(&url_build("127.0.0.1", port, "/raw"));
    handle.join().unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.body, "raw");
}
