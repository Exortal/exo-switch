//! Shared by the backend and desktop window. The discovery file contains only a
//! port number, never a URL; it cannot redirect the window to another host.
use super::Url;
use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::time::Duration;

/// The adjacent shell exits for a verified bundle, not a backend-only update.
pub const REPLACE_UI: &[u8] = b"bundle";

pub fn preferred() -> SocketAddr {
    let host = std::env::var("EXO_SWITCH_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port = std::env::var("EXO_SWITCH_PORT")
        .ok()
        .and_then(|v| v.trim().parse::<u16>().ok())
        .filter(|p| *p != 0)
        .unwrap_or(8791);
    (host.trim().trim_matches(['[', ']']), port)
        .to_socket_addrs()
        .ok()
        .and_then(|mut a| a.next())
        .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], port)))
}

pub fn record_path(addr: SocketAddr) -> PathBuf {
    std::env::home_dir()
        .unwrap_or_default()
        .join("ExoProxy")
        .join(format!(
            "listener-{}-{}.port",
            addr.ip().to_string().replace(':', "_"),
            addr.port()
        ))
}

/// Windows and Unix launchers use a local file, not a credential-bearing command line.
pub fn launcher_url() -> Option<String> {
    let addr = preferred();
    if !addr.ip().is_loopback() {
        return None;
    }
    let file = record_path(addr).with_extension("html");
    if !file.is_file() {
        return None;
    }
    Url::from_file_path(file).ok().map(|url| url.into())
}

pub fn remembered(preferred: SocketAddr) -> Option<SocketAddr> {
    let port = std::fs::read_to_string(record_path(preferred))
        .ok()?
        .trim()
        .parse::<u16>()
        .ok()?;
    (port != 0).then(|| SocketAddr::new(preferred.ip(), port))
}

pub fn client_addr(addr: SocketAddr) -> SocketAddr {
    let ip = match addr.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::from([127, 0, 0, 1]),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    SocketAddr::new(ip, addr.port())
}

pub fn health_version(addr: SocketAddr) -> Option<String> {
    fn check(addr: SocketAddr) -> io::Result<Option<String>> {
        let mut s = TcpStream::connect_timeout(&addr, Duration::from_millis(220))?;
        s.set_read_timeout(Some(Duration::from_millis(450)))?;
        s.set_write_timeout(Some(Duration::from_millis(220)))?;
        write!(
            s,
            "GET /_api/health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        )?;
        let mut response = String::new();
        s.take(4096).read_to_string(&mut response)?;
        if !response.starts_with("HTTP/1.1 200") {
            return Ok(None);
        }
        let Some((_, body)) = response.split_once("\r\n\r\n") else {
            return Ok(None);
        };
        if !body.contains("\"app\":\"exo-switch\"") {
            return Ok(None);
        }
        let ver = body
            .split("\"version\":\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .unwrap_or("")
            .to_string();
        Ok(Some(ver))
    }
    check(client_addr(addr)).unwrap_or(None)
}

pub fn healthy(addr: SocketAddr) -> bool {
    health_version(addr).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unspecified_bind_addresses_are_never_advertised() {
        assert_eq!(
            client_addr("0.0.0.0:8792".parse().unwrap()).to_string(),
            "127.0.0.1:8792"
        );
        assert_eq!(
            client_addr("[::]:54321".parse().unwrap()).to_string(),
            "[::1]:54321"
        );
    }
}
