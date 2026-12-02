//! Messages the dashboard sends the owner through the relay: the delivery test (7.5) and the
//! emailed sign-in code. Plain text, as short as the old templates' facts.

use mail_builder::MessageBuilder;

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
}
