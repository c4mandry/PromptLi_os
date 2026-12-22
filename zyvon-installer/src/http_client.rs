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

/// GET /api/os/latest → the release manifest (version, iso_url, sha256, …).
/// `edition` (the installed major version) is sent so the server can return
/// the per-edition manifest; when the server ignores it, the caller must
/// still verify the major matches (see newer_release_available). Returns the
/// parsed JSON, or None if the endpoint is unreachable/missing.
pub fn fetch_latest(site_url: &str, edition: &str) -> Option<serde_json::Value> {
    let resp = agent()
        .get(&format!(
            "{}/api/os/latest?edition={edition}",
            trim_slash(site_url)
        ))
        .set("Accept", "application/json")
        .call()
        .ok()?;
    if resp.status() != 200 {
        return None;
    }
    resp.into_json::<serde_json::Value>().ok()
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

    #[test]
    fn production_limits_are_bounded() {
        assert!(CONNECT_TIMEOUT <= REQUEST_TIMEOUT);
        assert!(REQUEST_TIMEOUT <= Duration::from_secs(60));
    }
}
