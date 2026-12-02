//! Delivery status notifications (RFC 3464) for a local sender whose mail could not be sent
//! (03-PROTOCOLS section 3). They go into the sender's own INBOX, never out: a bounce for a
//! sender elsewhere would be backscatter.

use mail_builder::MessageBuilder;
use mail_builder::headers::address::Address as Mailbox;
use mail_builder::headers::content_type::ContentType;
use mail_builder::mime::MimePart;
use mailadmin_core::Address;

/// How much of the original body is returned.
const RETURNED_BODY: usize = 10 * 1024;
/// How much of the original header section is returned.
const RETURNED_HEADERS: usize = 64 * 1024;
/// Characters of a relay reply quoted in the report; lines must stay under 998 bytes.
const QUOTED_REPLY: usize = 800;

/// One recipient that could not be reached, and the relay's last word about it.
#[derive(Debug, Clone, Copy)]
pub struct Failure<'a> {
    /// Who it was for.
    pub recipient: &'a Address,
    /// The reply, such as `550 5.1.1 no such user`.
    pub reply: &'a str,
}

/// Who sends the notification, to whom, and when.
#[derive(Debug, Clone, Copy)]
pub struct Notice<'a> {
    /// This server's name, for `MAILER-DAEMON@` and the `Message-ID`.
    pub hostname: &'a str,
    /// The local sender the mail came from.
    pub sender: &'a Address,
    /// Unix seconds.
    pub now: i64,
    /// Makes the `Message-ID` unique, such as the queue file name.
    pub unique: &'a str,
}

/// The notification for `failures` of the message `original`.
pub fn bounce(
    notice: &Notice<'_>,
    failures: &[Failure<'_>],
    original: &[u8],
) -> std::io::Result<Vec<u8>> {
    let daemon = format!("MAILER-DAEMON@{}", notice.hostname);
    let report = ContentType::new("multipart/report").attribute("report-type", "delivery-status");
    let parts = vec![
        MimePart::new("text/plain", explanation(failures)),
        MimePart::new(
            "message/delivery-status",
            status_report(notice.hostname, failures),
        )
        .transfer_encoding("7bit"),
        MimePart::new("message/rfc822", returned(original)).transfer_encoding("8bit"),
    ];
    MessageBuilder::new()
        .from(Mailbox::new_address(Some("Mail Delivery System"), daemon))
        .to(notice.sender.as_str())
        .subject("Undelivered Mail Returned to Sender")
        .header(
            "Auto-Submitted",
            mail_builder::headers::raw::Raw::new("auto-replied"),
        )
        .date(notice.now)
        .message_id(format!("{}.bounce@{}", notice.unique, notice.hostname))
        .body(MimePart::new(report, parts))
        .write_to_vec()
}

fn explanation(failures: &[Failure<'_>]) -> String {
    let mut text =
        String::from("Your message could not be delivered to the following recipients:\r\n\r\n");
    for failure in failures {
        text.push_str(&format!(
            "  {}: {}\r\n",
            failure.recipient.as_str(),
            clean(failure.reply)
        ));
    }
    text
}

/// The machine-readable part: one block for the server, one per recipient.
fn status_report(hostname: &str, failures: &[Failure<'_>]) -> String {
    let mut report = format!("Reporting-MTA: dns; {hostname}\r\n");
    for failure in failures {
        report.push_str(&format!(
            "\r\nFinal-Recipient: rfc822; {}\r\nAction: failed\r\nStatus: {}\r\nDiagnostic-Code: {}; {}\r\n",
            failure.recipient.as_str(),
            status(failure.reply),
            diagnostic_type(failure.reply),
            clean(failure.reply),
        ));
    }
    report
}

/// `smtp` for a relay's reply; our own words (a connection that failed) are not one.
fn diagnostic_type(reply: &str) -> &'static str {
    let code = reply.get(..3).unwrap_or_default();
    if code.len() == 3 && code.bytes().all(|byte| byte.is_ascii_digit()) {
        "smtp"
    } else {
        "X-mailadmin"
    }
}

/// The enhanced status code of the reply (RFC 3463), or one from its basic code; a temporary
/// failure that is bounced has run out of time (4.4.7).
fn status(reply: &str) -> String {
    let mut words = reply.split_ascii_whitespace();
    let basic = words.next().unwrap_or_default();
    let enhanced = words.next().filter(|word| is_enhanced_code(word));
    match enhanced {
        Some(code) => code.to_owned(),
        None if basic.starts_with('4') => "4.4.7".to_owned(),
        None => "5.0.0".to_owned(),
    }
}

fn is_enhanced_code(word: &str) -> bool {
    let parts: Vec<&str> = word.split('.').collect();
    let numeric = |part: &&str| {
        (1..=3).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_digit())
    };
    parts.len() == 3
        && parts.iter().all(numeric)
        && matches!(parts.first(), Some(&("2" | "4" | "5")))
}

/// The reply as one line of printable text: it comes from another server.
fn clean(reply: &str) -> String {
    // The report is US-ASCII (RFC 3464) with lines under 998 bytes.
    reply
        .chars()
        .take(QUOTED_REPLY)
        .map(|character| {
            if character.is_ascii_graphic() {
                character
            } else if character == ' ' || character.is_control() {
                ' '
            } else {
                '?'
            }
        })
        .collect()
}

/// The headers of the original and the start of its body, each cut at the end of a line.
fn returned(original: &[u8]) -> Vec<u8> {
    // The blank line ends the headers, whether lines end in CR LF or LF alone.
    let body_start = original
        .windows(2)
        .position(|pair| pair == b"\n\n")
        .map(|at| at + 2)
        .into_iter()
        .chain(
            original
                .windows(3)
                .position(|run| run == b"\n\r\n")
                .map(|at| at + 3),
        )
        .min()
        .unwrap_or(original.len());
    let (headers, body) = original.split_at(body_start);
    [
        up_to_line(headers, RETURNED_HEADERS),
        up_to_line(body, RETURNED_BODY),
    ]
    .concat()
}

/// At most `limit` bytes, ending with a whole line when anything is cut.
fn up_to_line(bytes: &[u8], limit: usize) -> &[u8] {
    if bytes.len() <= limit {
        return bytes;
    }
    let start = bytes.get(..limit).unwrap_or_default();
    let line_end = start
        .iter()
        .rposition(|&byte| byte == b'\n')
        .map_or(0, |at| at + 1);
    start.get(..line_end).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mail_parser::MessageParser;

    const NOW: i64 = 1_764_547_200;

    fn address(text: &str) -> Address {
        Address::parse(text).expect("address")
    }

    #[test]
    fn a_report_with_explanation_status_and_the_original() {
        let sender = address("mail@rsalehin24.me");
        let gone = address("gone@example.com");
        let late = address("late@example.org");
        let failures = [
            Failure {
                recipient: &gone,
                reply: "550 5.1.1 no such user",
            },
            Failure {
                recipient: &late,
                reply: "451 try again\r\nInjected: yes",
            },
        ];
        let notice = Notice {
            hostname: "mail.rsalehin24.me",
            sender: &sender,
            now: NOW,
            unique: "0123abcd",
        };
        let original = b"From: mail@rsalehin24.me\r\nSubject: hello\r\n\r\nbody\r\n";
        let bytes = bounce(&notice, &failures, original).expect("bounce");

        let parsed = MessageParser::new().parse(&bytes).expect("parse");
        assert_eq!(
            parsed.subject(),
            Some("Undelivered Mail Returned to Sender")
        );
        let root = parsed.root_part();
        let content_type = root.content_type().expect("content type");
        assert_eq!(content_type.ctype(), "multipart");
        assert_eq!(content_type.subtype(), Some("report"));
        assert_eq!(
            content_type.attribute("report-type"),
            Some("delivery-status")
        );
        let text = String::from_utf8_lossy(&bytes);
        assert!(
            text.contains("Message-ID: <0123abcd.bounce@mail.rsalehin24.me>"),
            "{text}"
        );
        assert!(text.contains("Auto-Submitted: auto-replied"), "{text}");
        assert!(
            text.contains("To: <mail@rsalehin24.me>") || text.contains("To: mail@rsalehin24.me"),
            "{text}"
        );
        assert!(
            text.contains(
                "Final-Recipient: rfc822; gone@example.com\r\nAction: failed\r\nStatus: 5.1.1\r\n"
            ),
            "{text}"
        );
        assert!(
            text.contains(
                "Status: 4.4.7\r\nDiagnostic-Code: smtp; 451 try again  Injected: yes\r\n"
            ),
            "{text}"
        );
        assert!(!text.contains("\r\nInjected: yes"), "{text}");
        assert!(text.contains("Subject: hello\r\n\r\nbody\r\n"), "{text}");
    }

    #[test]
    fn only_the_start_of_a_long_body_is_returned_whole_lines_only() {
        let line = "x".repeat(99) + "\r\n";
        let original = format!("Subject: long\r\n\r\n{}", line.repeat(200));
        let returned = returned(original.as_bytes());
        let body = returned.len() - "Subject: long\r\n\r\n".len();
        assert!(
            body <= RETURNED_BODY && body > RETURNED_BODY - 101,
            "{body}"
        );
        assert!(returned.ends_with(b"\r\n"));
        assert_eq!(super::returned(b"no blank line"), b"no blank line");
        let unix = format!("Subject: s\n\n{}", "y\n".repeat(1_000_000));
        assert!(super::returned(unix.as_bytes()).len() <= RETURNED_BODY + 16);
        let headers_only = "X-Long: y\r\n".repeat(100_000);
        assert!(super::returned(headers_only.as_bytes()).len() <= RETURNED_HEADERS);
    }

    #[test]
    fn status_codes() {
        assert_eq!(status("550 5.7.1 refused"), "5.7.1");
        assert_eq!(status("421 4.4.2 timeout"), "4.4.2");
        assert_eq!(status("554 transaction failed"), "5.0.0");
        assert_eq!(status("452 busy"), "4.4.7");
        assert_eq!(status("550 9.9.9 odd"), "5.0.0");
        assert_eq!(status("550 5.1.1234 odd"), "5.0.0");
        assert_eq!(status(""), "5.0.0");
    }

    #[test]
    fn quoted_replies_stay_short_and_ascii() {
        let long = format!("550 5.1.1 Empf\u{e4}nger {}", "x".repeat(5000));
        let cleaned = clean(&long);
        assert!(
            cleaned.len() <= QUOTED_REPLY && cleaned.is_ascii(),
            "{cleaned}"
        );
        assert!(cleaned.starts_with("550 5.1.1 Empf?nger"));
        assert_eq!(diagnostic_type("connection failed: reset"), "X-mailadmin");
        assert_eq!(diagnostic_type("451 4.4.1 later"), "smtp");
    }
}
