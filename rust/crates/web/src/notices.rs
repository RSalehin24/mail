//! Messages the dashboard sends the owner through the relay: the delivery test (7.5), the
//! emailed sign-in code and alerts (7.9). Plain text, as short as the old templates' facts.

use mail_builder::MessageBuilder;
use mailadmin_store::AlertEvent;
use time::OffsetDateTime;

/// Who sends a notice to whom, from which server, and when.
#[derive(Debug, Clone, Copy)]
pub struct Notice<'a> {
    /// The sending address (a mailbox of ours).
    pub from: &'a str,
    /// The owner.
    pub to: &'a str,
    /// This server's name, for the facts and the `Message-ID`.
    pub hostname: &'a str,
    /// Unix seconds.
    pub now: i64,
    /// Makes the `Message-ID` unique.
    pub unique: &'a str,
}

/// The delivery test: the owner enters its id to confirm it arrived.
pub fn delivery_test(notice: &Notice<'_>, test_id: &str) -> std::io::Result<Vec<u8>> {
    let body = format!(
        "This message confirms that Mail Admin can send email.\r\n\
         Enter the test ID in Mail Admin to finish the check.\r\n\r\n\
         Service:   {}\r\nRecipient: {}\r\nTest ID:   {test_id}\r\n",
        notice.hostname, notice.to
    );
    compose(notice, "[Mail Admin] Email delivery test", body)
}

/// An emailed sign-in code.
pub fn sign_in_code(notice: &Notice<'_>, code: &str) -> std::io::Result<Vec<u8>> {
    let body = format!(
        "Enter this code in Mail Admin. It expires in 5 minutes.\r\n\
         If you did not request it, ignore this message and do not share the code.\r\n\r\n\
         Code: {code}\r\n"
    );
    compose(notice, "[Mail Admin] Your verification code", body)
}

/// An alert: what changed, when, and what to do about it.
pub fn alert(notice: &Notice<'_>, event: &AlertEvent) -> std::io::Result<Vec<u8>> {
    let (check, status) = (readable(&event.name), readable(&event.condition));
    let body = format!(
        "{}\r\n\r\nStatus:    {status}\r\nCheck:     {check}\r\nService:   {}\r\n\
         Observed:  {}\r\nReference: {}\r\n",
        hint(&event.name, &event.condition),
        notice.hostname,
        utc(event.observed_at),
        event.id
    );
    compose(notice, &format!("[Mail Admin] {check}: {status}"), body)
}

/// `host_capacity` as "Host capacity".
fn readable(code: &str) -> String {
    let spaced = code.replace('_', " ");
    let mut letters = spaced.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

/// What the owner should do; a recovery needs nothing.
fn hint(name: &str, condition: &str) -> &'static str {
    if condition == "recovered" {
        return "The check passes again; nothing needs doing.";
    }
    match name {
        "host_capacity" => "Free disk space or inodes on the server before mail stops arriving.",
        "external_tls_993" | "external_tls_443" if condition == "unknown" => {
            "The served certificate could not be read. Check the certificate in the server log."
        }
        "external_tls_993" | "external_tls_443" => {
            "The certificate was not renewed in time. Check the renewal in the server log."
        }
        "sign_in_failures" => "Many sign-ins failed in the last hour. Check who is guessing.",
        "outbound_queue" => "Outgoing mail is waiting. Check the relay and its sending limits.",
        "relay_refusal" => "The relay refused our login or a message. Check the relay settings.",
        _ => "Look at the server status in Mail Admin.",
    }
}

/// `2026-12-03 10:00:00 UTC`.
fn utc(unix: i64) -> String {
    OffsetDateTime::from_unix_timestamp(unix).map_or_else(
        |_| unix.to_string(),
        |moment| {
            format!(
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
                moment.year(),
                u8::from(moment.month()),
                moment.day(),
                moment.hour(),
                moment.minute(),
                moment.second()
            )
        },
    )
}

fn compose(notice: &Notice<'_>, subject: &str, body: String) -> std::io::Result<Vec<u8>> {
    MessageBuilder::new()
        .from(("Mail Admin", notice.from))
        .to(notice.to)
        .subject(subject)
        .date(notice.now)
        .message_id(format!("{}@{}", notice.unique, notice.hostname))
        .header(
            "Auto-Submitted",
            mail_builder::headers::raw::Raw::new("auto-generated"),
        )
        .text_body(body)
        .write_to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTICE: Notice<'static> = Notice {
        from: "mail@rsalehin24.me",
        to: "owner@example.org",
        hostname: "mail.rsalehin24.me",
        now: 1_764_000_000,
        unique: "abc",
    };

    #[test]
    fn the_delivery_test_carries_its_id_and_headers() {
        let message =
            String::from_utf8(delivery_test(&NOTICE, "t-123").expect("message")).expect("text");
        for expected in [
            "From: \"Mail Admin\" <mail@rsalehin24.me>",
            "To: <owner@example.org>",
            "Subject: [Mail Admin] Email delivery test",
            "Message-ID: <abc@mail.rsalehin24.me>",
            "Auto-Submitted: auto-generated",
            "Test ID:   t-123",
        ] {
            assert!(message.contains(expected), "{expected}\n{message}");
        }
    }

    #[test]
    fn the_code_mail_carries_the_code() {
        let message =
            String::from_utf8(sign_in_code(&NOTICE, "123456").expect("message")).expect("text");
        assert!(message.contains("Code: 123456"));
        assert!(message.contains("Subject: [Mail Admin] Your verification code"));
    }

    #[test]
    fn an_alert_reads_as_facts_and_a_hint() {
        let event = AlertEvent {
            id: "ref-1".to_owned(),
            name: "host_capacity".to_owned(),
            condition: "low".to_owned(),
            observed_at: 1_764_756_000,
        };
        let message = String::from_utf8(alert(&NOTICE, &event).expect("message")).expect("text");
        for expected in [
            "Subject: [Mail Admin] Host capacity: Low",
            "Status:    Low",
            "Observed:  2025-12-03 10:00:00 UTC",
            "Reference: ref-1",
            "Free disk space",
        ] {
            assert!(message.contains(expected), "{expected}\n{message}");
        }
    }
}
