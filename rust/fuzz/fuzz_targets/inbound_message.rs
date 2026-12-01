//! A received message through header stamping and the DKIM/DMARC message parser. Beyond "no
//! panic": the stored header section holds exactly our one `Return-Path`.
#![no_main]

use libfuzzer_sys::fuzz_target;
use mail_auth::AuthenticatedMessage;
use mailadmin_smtp::{Envelope, Receipt, stamp};

/// SMTP refuses a CR or LF that is not part of CR LF, so stored messages never hold one.
fn has_bare_line_end(message: &[u8]) -> bool {
    message.iter().enumerate().any(|(at, &byte)| match byte {
        b'\r' => message.get(at + 1) != Some(&b'\n'),
        b'\n' => at == 0 || message.get(at - 1) != Some(&b'\r'),
        _ => false,
    })
}

fn is_return_path(line: &[u8]) -> bool {
    let name = line.split(|&byte| byte == b':').next().unwrap_or_default();
    name.len() < line.len() && name.trim_ascii_end().eq_ignore_ascii_case(b"return-path")
}

fuzz_target!(|message: &[u8]| {
    let _ = AuthenticatedMessage::parse(message);
    if has_bare_line_end(message) {
        return;
    }
    let envelope = Envelope {
        helo: "client.example".to_owned(),
        sender: Some("a@sender.example".to_owned()),
        recipients: vec!["u@example.org".to_owned()],
        tls: false,
    };
    let receipt = Receipt {
        hostname: "mail.example.org",
        envelope: &envelope,
        peer: std::net::IpAddr::from([192, 0, 2, 1]),
        id: "fuzz",
        now: 0,
    };
    let Ok(stored) = stamp(message, receipt, None) else {
        return;
    };
    let section_end = stored
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map_or(stored.len(), |at| at + 2);
    let paths = stored[..section_end]
        .split(|&byte| byte == b'\n')
        .filter(|line| is_return_path(line))
        .count();
    assert_eq!(paths, 1, "{:?}", String::from_utf8_lossy(&stored));
});
