//! Privacy invariants for the diagnostics client, checked against a real socket.

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;

use naftx_core::telemetry::{self, Outcome};

/// A loopback collector that never accepts, so any connection attempt is visible.
fn idle_collector() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    (listener, url)
}

fn assert_untouched(listener: &TcpListener, home: &std::path::Path) {
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock,
        "a connection was attempted"
    );
    assert_eq!(
        std::fs::read_dir(home).unwrap().count(),
        0,
        "identifiers were written"
    );
}

#[test]
fn disabled_sends_and_writes_nothing() {
    let home = tempfile::tempdir().unwrap();
    let (listener, url) = idle_collector();
    let outcome = telemetry::report_startup(home.path(), false, None, Some(&url), 1).unwrap();
    assert_eq!(outcome, Outcome::Disabled);
    assert_untouched(&listener, home.path());
}

#[test]
fn do_not_track_overrides_opt_in() {
    let home = tempfile::tempdir().unwrap();
    let (listener, url) = idle_collector();
    let dnt = Some(OsStr::new("1"));
    let outcome = telemetry::report_startup(home.path(), true, dnt, Some(&url), 1).unwrap();
    assert_eq!(outcome, Outcome::DoNotTrack);
    assert_untouched(&listener, home.path());
}

#[test]
fn missing_or_insecure_endpoint_sends_nothing() {
    let home = tempfile::tempdir().unwrap();
    for endpoint in [None, Some("http://collector.invalid/v1")] {
        let outcome = telemetry::report_startup(home.path(), true, None, endpoint, 1).unwrap();
        assert_eq!(outcome, Outcome::NoEndpoint);
    }
    assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
}

/// Accepts one request, replies 204 and returns the JSON body.
fn collect_one(listener: TcpListener) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        let mut buf = [0; 1024];
        loop {
            let n = stream.read(&mut buf).unwrap();
            request.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&request);
            if let Some((_, body)) = text.split_once("\r\n\r\n")
                && body.ends_with('}')
            {
                stream
                    .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                    .unwrap();
                return body.to_owned();
            }
            assert!(n > 0, "connection closed early");
        }
    })
}

fn send_once(home: &std::path::Path, day: u64) -> serde_json::Value {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = collect_one(listener);
    let outcome = telemetry::report_startup(home, true, None, Some(&url), day).unwrap();
    assert_eq!(outcome, Outcome::Sent);
    serde_json::from_str(&server.join().unwrap()).unwrap()
}

#[test]
fn opted_in_payload_is_minimal_and_rotates_daily() {
    let home = tempfile::tempdir().unwrap();
    let first = send_once(home.path(), 100);
    let same_day = send_once(home.path(), 100);
    let next_day = send_once(home.path(), 101);

    let mut fields: Vec<_> = first.as_object().unwrap().keys().cloned().collect();
    fields.sort();
    assert_eq!(fields, ["arch", "daily_id", "event", "os", "version"]);
    assert_eq!(first["daily_id"], same_day["daily_id"]);
    assert_ne!(first["daily_id"], next_day["daily_id"]);

    // The raw install UUID never leaves the machine.
    let install = std::fs::read_to_string(home.path().join("install_id")).unwrap();
    assert!(!first.to_string().contains(install.trim()));

    telemetry::purge(home.path()).unwrap();
    assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
}

#[test]
fn telemetry_module_stays_auditable() {
    let lines = include_str!("../src/telemetry.rs").lines().count();
    assert!(
        lines < 150,
        "telemetry.rs is {lines} lines; the limit is 150"
    );
}
