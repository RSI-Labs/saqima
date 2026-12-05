//! TCP, UDP, DNS and IP helpers mirroring the compiled `net` module.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr as StdIpAddr, TcpListener as StdTcpListener, TcpStream as StdTcpStream};

/// An IPv4 address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IpAddr {
    pub a: u8,
    pub b: u8,
    pub c: u8,
    pub d: u8,
}

impl IpAddr {
    pub fn parse(value: &str) -> Option<Self> {
        match value.parse::<std::net::Ipv4Addr>() {
            Ok(address) => {
                let octets = address.octets();
                Some(Self {
                    a: octets[0],
                    b: octets[1],
                    c: octets[2],
                    d: octets[3],
                })
            }
            Err(_) => None,
        }
    }

    pub fn is_private(self) -> bool {
        self.a == 10
            || (self.a == 172 && (16..=31).contains(&self.b))
            || (self.a == 192 && self.b == 168)
            || self.a == 127
    }

    pub fn to_std(self) -> StdIpAddr {
        StdIpAddr::V4(std::net::Ipv4Addr::new(self.a, self.b, self.c, self.d))
    }
}

impl std::fmt::Display for IpAddr {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}.{}.{}.{}", self.a, self.b, self.c, self.d)
    }
}

/// A host/port socket address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SocketAddr {
    pub host: String,
    pub port: u16,
}

impl SocketAddr {
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
        }
    }
}

impl std::fmt::Display for SocketAddr {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}:{}", self.host, self.port)
    }
}

/// Resolve a host name to IP addresses.
pub fn dns_lookup(host: &str) -> Vec<StdIpAddr> {
    use std::net::ToSocketAddrs;
    (host, 0)
        .to_socket_addrs()
        .map(|addresses| addresses.map(|address| address.ip()).collect())
        .unwrap_or_default()
}

pub fn dns_lookup_first(host: &str) -> Option<StdIpAddr> {
    dns_lookup(host).into_iter().next()
}

/// A line read from a TCP stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TcpLine {
    pub status: i32,
    pub line: String,
}

impl TcpLine {
    pub fn is_line(&self) -> bool {
        self.status == 1
    }

    pub fn is_pending(&self) -> bool {
        self.status == 0
    }

    pub fn is_closed(&self) -> bool {
        self.status == 2
    }
}

/// A listening TCP socket.
#[derive(Debug)]
pub struct TcpListener {
    inner: StdTcpListener,
}

pub fn tcp_bind(host: &str, port: u16) -> std::io::Result<TcpListener> {
    let listener = StdTcpListener::bind((host, port))?;
    listener.set_nonblocking(false)?;
    Ok(TcpListener { inner: listener })
}

impl TcpListener {
    pub fn port(&self) -> u16 {
        self.inner
            .local_addr()
            .map(|value| value.port())
            .unwrap_or(0)
    }

    pub fn accept(&self) -> std::io::Result<TcpStream> {
        let (stream, _) = self.inner.accept()?;
        TcpStream::from_std(stream)
    }
}

/// A connected TCP stream with line-oriented helpers.
#[derive(Debug)]
pub struct TcpStream {
    reader: BufReader<StdTcpStream>,
    writer: StdTcpStream,
}

pub fn tcp_connect(host: &str, port: u16) -> std::io::Result<TcpStream> {
    let stream = StdTcpStream::connect((host, port))?;
    TcpStream::from_std(stream)
}

impl TcpStream {
    fn from_std(stream: StdTcpStream) -> std::io::Result<Self> {
        let writer = stream.try_clone()?;
        Ok(Self {
            reader: BufReader::new(stream),
            writer,
        })
    }

    pub fn read_line(&mut self) -> std::io::Result<TcpLine> {
        let mut line = String::new();
        let read = self.reader.read_line(&mut line)?;
        if read == 0 {
            return Ok(TcpLine {
                status: 2,
                line: String::new(),
            });
        }
        while line.ends_with('\n') || line.ends_with('\r') {
            line.pop();
        }
        Ok(TcpLine { status: 1, line })
    }

    pub fn write_line(&mut self, line: &str) -> std::io::Result<()> {
        self.writer.write_all(line.as_bytes())?;
        self.writer.write_all(b"\n")?;
        self.writer.flush()
    }

    pub fn shutdown_write(&mut self) -> std::io::Result<()> {
        self.writer.shutdown(std::net::Shutdown::Write)
    }

    /// Read up to `max` raw bytes.
    pub fn read_some(&mut self, max: usize) -> std::io::Result<Vec<u8>> {
        let mut buffer = vec![0u8; max.max(1)];
        let read = self.reader.read(&mut buffer)?;
        buffer.truncate(read);
        Ok(buffer)
    }

    /// Write raw bytes and flush.
    pub fn write_all_bytes(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.writer.write_all(data)?;
        self.writer.flush()
    }
}

/// A received UDP datagram.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UdpPacket {
    pub status: i32,
    pub line: String,
    pub host: String,
    pub port: u16,
}

impl UdpPacket {
    pub fn is_packet(&self) -> bool {
        self.status == 1
    }

    pub fn is_pending(&self) -> bool {
        self.status == 0
    }
}

/// A bound UDP socket.
#[derive(Debug)]
pub struct UdpSocket {
    inner: std::net::UdpSocket,
}

pub fn udp_bind(host: &str, port: u16) -> std::io::Result<UdpSocket> {
    std::net::UdpSocket::bind((host, port)).map(|inner| UdpSocket { inner })
}

impl UdpSocket {
    pub fn port(&self) -> u16 {
        self.inner
            .local_addr()
            .map(|value| value.port())
            .unwrap_or(0)
    }

    pub fn recv_from(&self, buffer: &mut [u8]) -> std::io::Result<UdpPacket> {
        let (length, peer) = self.inner.recv_from(buffer)?;
        Ok(UdpPacket {
            status: 1,
            line: String::from_utf8_lossy(&buffer[..length]).into_owned(),
            host: peer.ip().to_string(),
            port: peer.port(),
        })
    }

    pub fn send_to(&self, host: &str, port: u16, line: &str) -> std::io::Result<usize> {
        self.inner.send_to(line.as_bytes(), (host, port))
    }
}

/// Supported transport kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SocketKind {
    Tcp,
    Udp,
}

pub fn socket_kind_name(kind: SocketKind) -> &'static str {
    match kind {
        SocketKind::Tcp => "tcp",
        SocketKind::Udp => "udp",
    }
}

pub fn net_supported() -> bool {
    true
}

pub fn ip_parse(value: &str) -> Option<IpAddr> {
    IpAddr::parse(value)
}

pub fn ip_to_string(ip: &IpAddr) -> String {
    ip.to_string()
}

pub fn ip_is_private(ip: &IpAddr) -> bool {
    ip.is_private()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ip_and_dns_helpers_work() {
        let address = IpAddr::parse("192.168.1.42").unwrap();
        assert_eq!(address.to_string(), "192.168.1.42");
        assert!(address.is_private());
        assert!(IpAddr::parse("999.1.2.3").is_none());
        assert!(!dns_lookup("localhost").is_empty());
        assert!(dns_lookup_first("localhost").is_some());
    }

    #[test]
    fn tcp_and_udp_round_trip() {
        let listener = tcp_bind("127.0.0.1", 0).unwrap();
        let port = listener.port();
        let server = std::thread::spawn(move || {
            let mut stream = listener.accept().unwrap();
            let line = stream.read_line().unwrap();
            assert_eq!(line.line, "hello");
            stream.write_line("world").unwrap();
        });
        let mut client = tcp_connect("127.0.0.1", port).unwrap();
        client.write_line("hello").unwrap();
        let response = client.read_line().unwrap();
        assert_eq!(response.line, "world");
        server.join().unwrap();

        let receiver = udp_bind("127.0.0.1", 0).unwrap();
        let sender = udp_bind("127.0.0.1", 0).unwrap();
        sender
            .send_to("127.0.0.1", receiver.port(), "datagram")
            .unwrap();
        let mut buffer = [0u8; 64];
        let packet = receiver.recv_from(&mut buffer).unwrap();
        assert_eq!(packet.line, "datagram");
        assert_eq!(socket_kind_name(SocketKind::Tcp), "tcp");
        assert!(net_supported());
    }
}
