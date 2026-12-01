//! The built program as a server: it starts from a configuration file, takes a connection and
//! stops cleanly on `SIGTERM`.

#![allow(clippy::expect_used)]

mod support;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use support::{PROGRAM, Server, config};

/// The exit code, once the program has stopped by itself; `None` after ten seconds.
fn exit_code(child: &mut Child) -> Option<i32> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait().expect("wait") {
            return status.code();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

#[test]
fn it_serves_smtp_and_stops_on_sigterm() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let config = config(directory.path());
    let mut server = Server::start(&config);

    let stream = TcpStream::connect(server.address("smtp")).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("timeout");
    let mut reader = BufReader::new(stream.try_clone().expect("clone"));
    let mut greeting = String::new();
    reader.read_line(&mut greeting).expect("greeting");
    assert!(greeting.starts_with("220 mail.rsalehin24.me"), "{greeting}");
    (&stream).write_all(b"QUIT\r\n").expect("quit");

    // A second server on the same data directory must refuse to start.
    let second = Command::new(PROGRAM)
        .args(["serve", "--config"])
        .arg(&config)
        .output()
        .expect("run");
    assert!(!second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("in use"));

    let killed = Command::new("kill")
        .args(["-TERM", &server.child.id().to_string()])
        .status()
        .expect("kill");
    assert!(killed.success());
    assert_eq!(exit_code(&mut server.child), Some(0));
}

#[test]
fn a_missing_or_wrong_configuration_is_reported() {
    let output = Command::new(PROGRAM)
        .args(["serve", "--config", "/nonexistent/config.toml"])
        .output()
        .expect("run");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot read"));
}
