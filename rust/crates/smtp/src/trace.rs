//! The headers a receiving server adds, and the ones it must not let a sender pre-set.

use std::net::IpAddr;

use crate::Envelope;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc2822;

const LONGEST_HEADER: usize = 256 * 1024;
const MOST_HEADER_LINES: usize = 1_000;
/// More hops than this means the message is going round in a loop (RFC 5321 6.3).
const MOST_HOPS: usize = 100;

/// Why a message's header section is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderProblem {
    /// The header section is over the size or line limit.
    TooLarge,
    /// Too many `Received` headers: the message is going round.
    Loop,
}

/// Facts recorded in the `Received` header.
#[derive(Debug, Clone, Copy)]
pub struct Receipt<'a> {
    /// This server's name.
    pub hostname: &'a str,
    /// Who sent it and to whom.
    pub envelope: &'a Envelope,
    /// The client's address.
    pub peer: IpAddr,
    /// Identifier written into `Received`.
    pub id: &'a str,
    /// Unix time of receipt.
    pub now: i64,
}

/// Refuses a header section over the limits. Measured to the first blank line, because that is
/// as far as any reader may keep reading headers, whatever lies on the way. Check this before
/// anything parses the message: parsers cost memory and time per header.
pub fn check_header_limits(raw: &[u8]) -> Result<(), HeaderProblem> {
    if raw.starts_with(b"\r\n") {
        return Ok(());
    }
    let searched = raw.get(..LONGEST_HEADER + 4).unwrap_or(raw);
    let length = match searched.windows(4).position(|window| window == b"\r\n\r\n") {
        Some(at) => at + 2,
        None => raw.len(),
    };
    let section = raw.get(..length).unwrap_or(raw);
    let lines = || section.iter().filter(|&&byte| byte == b'\n').count();
    if length > LONGEST_HEADER || lines() > MOST_HEADER_LINES {
        Err(HeaderProblem::TooLarge)
    } else {
        Ok(())
    }
}

/// The message to store: our trace headers, any `results` header, then the original without
/// `Return-Path` and without `Authentication-Results` claiming to be ours.
pub fn stamp(
    raw: &[u8],
    receipt: Receipt<'_>,
    results: Option<&str>,
) -> Result<Vec<u8>, HeaderProblem> {
    check_header_limits(raw)?;
    let (fields, rest) = header_section(raw);
    if count(&fields, "received") > MOST_HOPS {
        return Err(HeaderProblem::Loop);
    }
    let mut stamped = Vec::with_capacity(raw.len() + 512);
    let sender = receipt.envelope.sender.as_deref().unwrap_or_default();
    stamped.extend_from_slice(format!("Return-Path: <{sender}>\r\n").as_bytes());
    if let Some(results) = results {
        stamped.extend_from_slice(results.as_bytes());
    }
    stamped.extend_from_slice(received(receipt).as_bytes());
    for field in &fields {
        if !forged(field, receipt.hostname) {
            stamped.extend_from_slice(field);
        }
    }
    // Whatever is not a header must be behind a blank line, or a lenient reader could take it
    // (or something after it) for one of ours.
    if !rest.starts_with(b"\r\n") && (fields.is_empty() || !rest.is_empty()) {
        stamped.extend_from_slice(b"\r\n");
    }
    stamped.extend_from_slice(rest);
    Ok(stamped)
}

/// Splits off the header fields, each with its continuation lines. The rest starts with the
/// blank line that ends the section, or with the first line that is not a header.
pub(crate) fn header_section(raw: &[u8]) -> (Vec<&[u8]>, &[u8]) {
    let mut fields: Vec<(usize, usize)> = Vec::new();
    let mut end = 0;
    for line in raw.split_inclusive(|&byte| byte == b'\n') {
        let continuation = matches!(line.first(), Some(b' ' | b'\t')) && !fields.is_empty();
        if !continuation && field_name(line).is_none() {
            break;
        }
        end += line.len();
        match fields.last_mut() {
            Some(last) if continuation => last.1 = end,
            _ => fields.push((end - line.len(), end)),
        }
    }
    let fields = fields
        .into_iter()
        .filter_map(|(from, to)| raw.get(from..to))
        .collect();
    (fields, raw.get(end..).unwrap_or_default())
}

/// The name before the colon: printable ASCII without spaces (RFC 5322 2.2), though the
/// obsolete form with spaces before the colon is still read.
fn field_name(line: &[u8]) -> Option<&[u8]> {
    let colon = line.iter().position(|&byte| byte == b':')?;
    let name = line.get(..colon)?.trim_ascii_end();
    (!name.is_empty() && name.iter().all(u8::is_ascii_graphic)).then_some(name)
}

pub(crate) fn is_named(field: &[u8], name: &str) -> bool {
    field_name(field).is_some_and(|found| found.eq_ignore_ascii_case(name.as_bytes()))
}

fn count(fields: &[&[u8]], name: &str) -> usize {
    fields.iter().filter(|field| is_named(field, name)).count()
}

fn forged(field: &[u8], hostname: &str) -> bool {
    is_named(field, "return-path")
        || (is_named(field, "authentication-results") && claims(field, hostname))
}

/// Whether the authserv-id (the first word of the value, comments aside) is our name.
fn claims(field: &[u8], hostname: &str) -> bool {
    let value = String::from_utf8_lossy(field);
    let value = value.split_once(':').map_or("", |(_, value)| value);
    authserv_id(value)
        .trim_end_matches('.')
        .eq_ignore_ascii_case(hostname)
}

/// The first token or quoted string after any comments and white space (RFC 8601 2.2).
fn authserv_id(value: &str) -> String {
    let mut characters = value.chars();
    let first = loop {
        match characters.next() {
            Some('(') => skip_comment(&mut characters),
            Some(character) if character.is_whitespace() || character == ';' => {}
            other => break other,
        }
    };
    match first {
        Some('"') => quoted(&mut characters),
        Some(first) => std::iter::once(first)
            .chain(characters.take_while(|&c| !c.is_whitespace() && c != ';' && c != '('))
            .collect(),
        None => String::new(),
    }
}

/// Passes over a comment whose `(` has been read; comments nest and may escape characters.
fn skip_comment(characters: &mut std::str::Chars<'_>) {
    let mut depth = 1_usize;
    while let Some(character) = characters.next() {
        match character {
            '\\' => {
                characters.next();
            }
            '(' => depth += 1,
            ')' if depth == 1 => return,
            ')' => depth -= 1,
            _ => {}
        }
    }
}

/// The content of a quoted string whose opening quote has been read.
fn quoted(characters: &mut std::str::Chars<'_>) -> String {
    let mut content = String::new();
    while let Some(character) = characters.next() {
        match character {
            '"' => break,
            '\\' => content.extend(characters.next()),
            other => content.push(other),
        }
    }
    content
}

fn received(receipt: Receipt<'_>) -> String {
    let Receipt {
        hostname,
        envelope,
        peer,
        id,
        now,
    } = receipt;
    let address = match peer {
        IpAddr::V4(address) => address.to_string(),
        IpAddr::V6(address) => format!("IPv6:{address}"),
    };
    let protocol = if envelope.tls { "ESMTPS" } else { "ESMTP" };
    let date = date_text(now);
    let helo = domain_like(&envelope.helo);
    format!(
        "Received: from {helo} ([{address}])\r\n\tby {hostname} with {protocol} id {id};\r\n\t{date}\r\n"
    )
}

/// The client chooses its greeting name; only what a domain or address literal can hold is
/// copied, so it cannot open comments or imitate the address that follows.
/// A date as headers write it (RFC 5322 section 3.3).
pub(crate) fn date_text(now: i64) -> String {
    // Only a clock far outside any real date cannot be written.
    OffsetDateTime::from_unix_timestamp(now)
        .ok()
        .and_then(|moment| moment.format(&Rfc2822).ok())
        .unwrap_or_else(|| "Thu, 01 Jan 1970 00:00:00 +0000".to_owned())
}

fn domain_like(name: &str) -> String {
    name.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || ".-_[]:".contains(character) {
                character
            } else {
                '?'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envelope() -> Envelope {
        Envelope {
            helo: "sender.example".to_owned(),
            sender: Some("a@sender.example".to_owned()),
            recipients: vec!["u@example.org".to_owned()],
            tls: true,
            account: None,
        }
    }

    fn stamp_text(raw: &str) -> Result<String, HeaderProblem> {
        let envelope = envelope();
        let receipt = Receipt {
            hostname: "mail.example.org",
            envelope: &envelope,
            peer: "192.0.2.7".parse().expect("address"),
            id: "abc123",
            now: 1_764_547_200,
        };
        let stamped = stamp(raw.as_bytes(), receipt, None)?;
        Ok(String::from_utf8(stamped).expect("utf8"))
    }

    const ADDED: &str = "Return-Path: <a@sender.example>\r\n\
        Received: from sender.example ([192.0.2.7])\r\n\
        \tby mail.example.org with ESMTPS id abc123;\r\n\
        \tMon, 01 Dec 2025 00:00:00 +0000\r\n";

    #[test]
    fn trace_headers_go_in_front_and_the_message_is_untouched() {
        let raw = "Subject: hi\r\n there\r\nFrom: a@b\r\n\r\nbody\r\n";
        assert_eq!(stamp_text(raw).expect("stamp"), format!("{ADDED}{raw}"));
    }

    #[test]
    fn headers_a_sender_must_not_set_are_removed_with_their_continuations() {
        let raw = "Return-Path: <forged@x>\r\n\
            Authentication-Results: mail.example.org;\r\n spf=pass\r\n\
            authentication-results : (comment) \"MAIL.example.org.\" 1; dkim=pass\r\n\
            Authentication-Results: other.example; spf=pass\r\n\
            Subject: hi\r\n\r\nReturn-Path: in the body\r\n";
        let kept = "Authentication-Results: other.example; spf=pass\r\n\
            Subject: hi\r\n\r\nReturn-Path: in the body\r\n";
        assert_eq!(stamp_text(raw).expect("stamp"), format!("{ADDED}{kept}"));
    }

    #[test]
    fn a_message_without_headers_keeps_its_text_in_the_body() {
        for raw in ["just text\r\n", " indented: not a header\r\n", ""] {
            assert_eq!(
                stamp_text(raw).expect("stamp"),
                format!("{ADDED}\r\n{raw}"),
                "{raw:?}"
            );
        }
        let blank_first = "\r\nbody\r\n";
        assert_eq!(
            stamp_text(blank_first).expect("stamp"),
            format!("{ADDED}{blank_first}")
        );
    }

    #[test]
    fn the_header_limits_cannot_be_stepped_around() {
        // A line no one reads as a header does not end the section for every parser.
        let hidden = format!(
            "x y: 1\r\n{}\r\nbody\r\n",
            "dkim-signature :v=2\r\n".repeat(2_000)
        );
        assert_eq!(
            check_header_limits(hidden.as_bytes()),
            Err(HeaderProblem::TooLarge)
        );
        let no_blank_line = "a:\r\n".repeat(100_000);
        assert_eq!(
            check_header_limits(no_blank_line.as_bytes()),
            Err(HeaderProblem::TooLarge)
        );
        let long_body = format!("Subject: x\r\n\r\n{}", "line\r\n".repeat(10_000));
        assert_eq!(check_header_limits(long_body.as_bytes()), Ok(()));
        let body_only = format!("\r\n{}", "line\r\n".repeat(10_000));
        assert_eq!(check_header_limits(body_only.as_bytes()), Ok(()));
    }

    #[test]
    fn oversize_headers_and_mail_loops_are_refused() {
        let lines = "X-A: 1\r\n".repeat(MOST_HEADER_LINES + 1);
        assert_eq!(stamp_text(&lines), Err(HeaderProblem::TooLarge));
        let long = format!("X-A: {}\r\n", " x\r\n ".repeat(60_000));
        assert_eq!(stamp_text(&long), Err(HeaderProblem::TooLarge));
        // RFC 5321 6.3: do not call it a loop below 100.
        assert!(stamp_text(&"Received: by x\r\n".repeat(100)).is_ok());
        let hops = "Received: by x\r\n".repeat(MOST_HOPS + 1);
        assert_eq!(stamp_text(&hops), Err(HeaderProblem::Loop));
        assert!(stamp_text(&"Received: by x\r\n".repeat(MOST_HOPS)).is_ok());
    }

    #[test]
    fn forged_results_hidden_behind_comments_and_quoting_are_removed() {
        for forged in [
            "(\\)) mail.example.org; dkim=pass",
            "mail.example.org(x)1; dkim=pass",
            "\"mail\\.example.org\"; dkim=pass",
            "((a) b) (c)mail.example.org; dkim=pass",
        ] {
            let raw = format!("Authentication-Results: {forged}\r\nSubject: x\r\n\r\n");
            let stamped = stamp_text(&raw).expect("stamp");
            assert!(!stamped.contains("dkim=pass"), "{forged}");
        }
        for other in [
            "mail.example.org.evil.test; a=b",
            "(mail.example.org) other; a=b",
        ] {
            let raw = format!("Authentication-Results: {other}\r\n\r\n");
            assert!(stamp_text(&raw).expect("stamp").contains(other), "{other}");
        }
    }

    #[test]
    fn nothing_after_a_line_that_is_no_header_can_pose_as_one() {
        let raw = "Subject: x\r\njunk\r\nAuthentication-Results: mail.example.org; dkim=pass\r\n\r\nbody\r\n";
        let stamped = stamp_text(raw).expect("stamp");
        let header = stamped.split("\r\n\r\n").next().unwrap_or_default();
        assert!(
            !header.contains("dkim=pass") && !header.contains("junk"),
            "{stamped}"
        );
    }

    #[test]
    fn a_greeting_name_cannot_add_comments_to_the_received_header() {
        let mut envelope = envelope();
        envelope.helo = "x([8.8.8.8])\"(".to_owned();
        let receipt = Receipt {
            hostname: "mail.example.org",
            envelope: &envelope,
            peer: "192.0.2.7".parse().expect("address"),
            id: "x",
            now: 0,
        };
        let stamped = stamp(b"\r\n", receipt, None).expect("stamp");
        let text = String::from_utf8(stamped).expect("utf8");
        assert!(text.contains("from x?[8.8.8.8]??? ([192.0.2.7])"), "{text}");
    }

    #[test]
    fn ipv6_peers_and_bounces_are_written_in_their_forms() {
        let mut envelope = envelope();
        envelope.sender = None;
        envelope.tls = false;
        let receipt = Receipt {
            hostname: "mail.example.org",
            envelope: &envelope,
            peer: "2001:db8::1".parse().expect("address"),
            id: "x",
            now: 0,
        };
        let stamped = stamp(
            b"\r\n",
            receipt,
            Some("Authentication-Results: ours; none\r\n"),
        );
        let text = String::from_utf8(stamped.expect("stamp")).expect("utf8");
        assert!(text.starts_with("Return-Path: <>\r\nAuthentication-Results: ours; none\r\n"));
        assert!(text.contains("([IPv6:2001:db8::1])") && text.contains("with ESMTP id"));
    }
}
