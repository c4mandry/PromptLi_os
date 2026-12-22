//! HTTP client for website enrollment (the one callback still needed).
//!
//! Uses `ureq` with rustls so there is no OpenSSL system dependency — the
//! installer binary stays minimal. (System updates now go through apt/pacman,
//! so the old ISO-download helpers were removed.)

use serde_json::json;
use std::io;
use std::time::Duration;

/// ureq's default agent waits forever for a reply once connected: a server
/// (or captive portal) that accepts the connection and never answers hung
/// the installer at "Registering with server" and `pkx -Syu` at the
/// release check. Every request here gives up after these limits.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

fn agent() -> ureq::Agent {
    agent_with(CONNECT_TIMEOUT, REQUEST_TIMEOUT)
}

fn agent_with(connect: Duration, total: Duration) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(connect)
        .timeout(total)
        .build()
}

/// POST /api/os/install -> enroll a machine, returning its token.
pub fn enroll(site_url: &str, version: &str, hostname: &str, machine_id: &str) -> io::Result<String> {
    let body = json!({
        "version": version,
        "hostname": hostname,
        "machine_id": machine_id,
    });

    let resp = agent()
        .post(&format!("{}/api/os/install", trim_slash(site_url)))
        .set("Content-Type", "application/json")
        .send_json(body)
        .map_err(|e| io::Error::other(e.to_string()))?;

    let code = resp.status();
    if !(200..300).contains(&code) {
        return Err(io::Error::other(
            format!("enrollment HTTP {code}"),
        ));
    }

    let parsed: serde_json::Value = resp
        .into_json()
        .map_err(|e| io::Error::other(e.to_string()))?;
    Ok(parsed["token"].as_str().unwrap_or("").to_string())
}

fn trim_slash(s: &str) -> &str {
    s.trim_end_matches('/')
}

/// GET /api/os/latest → the release manifest (version, update_filename,
/// sha256, …). `edition` (the installed major version) is sent so the server
/// can return the per-edition manifest; the caller must still verify that
/// the major matches. The error says in plain words why there is none: it
/// used to be dropped, and `pkx -Syu` then ended with "zyvon OS updated"
/// although it had never reached the server.
pub fn fetch_latest(site_url: &str, edition: &str) -> io::Result<serde_json::Value> {
    fetch_latest_with(&agent(), site_url, edition)
}

fn fetch_latest_with(agent: &ureq::Agent, site_url: &str, edition: &str) -> io::Result<serde_json::Value> {
    let site = trim_slash(site_url);
    let resp = agent
        .get(&format!("{site}/api/os/latest?edition={edition}"))
        .set("Accept", "application/json")
        .call()
        .map_err(|e| {
            io::Error::other(match e {
                ureq::Error::Status(code, _) => format!("{site} answered with an error (HTTP {code})"),
                ureq::Error::Transport(t) if t.to_string().contains("timed out") => {
                    format!("{site} did not answer in time")
                }
                ureq::Error::Transport(t) => format!("cannot reach {site} ({})", t.kind()),
            })
        })?;
    let slow = |e: &io::Error| e.kind() == io::ErrorKind::TimedOut || e.to_string().contains("timed out");
    let odd = || io::Error::other(format!("{site} sent something that is not a zyvon release"));
    let manifest: serde_json::Value = resp.into_json().map_err(|e| {
        if slow(&e) { io::Error::other(format!("{site} did not answer in time")) } else { odd() }
    })?;
    match manifest["version"].as_str() {
        Some(v) if !v.is_empty() => Ok(manifest),
        _ => Err(odd()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::time::Instant;

    /// A server that accepts the connection and never answers must not
    /// hang the caller: the agent gives up after its total timeout.
    #[test]
    fn silent_server_times_out() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        // Accept and hold the connection open without replying.
        let _holder = std::thread::spawn(move || {
            let conn = listener.accept();
            std::thread::sleep(Duration::from_secs(10));
            drop(conn);
        });
        let total = Duration::from_millis(1500);
        let start = Instant::now();
        let got = agent_with(Duration::from_secs(1), total)
            .get(&format!("http://127.0.0.1:{port}/api/os/latest?edition=1"))
            .call();
        let took = start.elapsed();
        assert!(got.is_err());
        assert!(took >= total - Duration::from_millis(200), "gave up too early: {took:?}");
        assert!(took < total + Duration::from_secs(3), "did not time out: {took:?}");
    }

    /// Answer one request with `reply`, return what fetch_latest makes of it.
    fn answer(reply: &'static str) -> io::Result<serde_json::Value> {
        use std::io::{Read, Write};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = conn.read(&mut buf);
            conn.write_all(reply.as_bytes()).unwrap();
        });
        let agent = agent_with(Duration::from_secs(1), Duration::from_secs(5));
        let got = fetch_latest_with(&agent, &format!("http://127.0.0.1:{port}/"), "1");
        server.join().unwrap();
        got
    }

    #[test]
    fn a_failed_check_says_why() {
        let ok = answer("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"version\":\"1.43.0\"}").unwrap();
        assert_eq!(ok["version"], "1.43.0");
        let e = answer("HTTP/1.1 500 Oops\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").unwrap_err();
        assert!(e.to_string().contains("HTTP 500"), "{e}");
        for page in ["<html>log in to the hotel Wi-Fi</html>", "{}", "{\"version\":\"\"}"] {
            let reply: &'static str =
                Box::leak(format!("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{page}").into_boxed_str());
            let e = answer(reply).unwrap_err();
            assert!(e.to_string().contains("not a zyvon release"), "{page}: {e}");
        }
        // Nobody listens there.
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let agent = agent_with(Duration::from_secs(1), Duration::from_secs(2));
        let e = fetch_latest_with(&agent, &format!("http://127.0.0.1:{port}"), "1").unwrap_err();
        assert!(e.to_string().contains("cannot reach"), "{e}");
    }

    #[test]
    fn production_limits_are_bounded() {
        assert!(CONNECT_TIMEOUT <= REQUEST_TIMEOUT);
        assert!(REQUEST_TIMEOUT <= Duration::from_secs(60));
    }
}
