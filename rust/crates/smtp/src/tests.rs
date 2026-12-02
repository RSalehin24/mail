//! Conversations with the session, as a mail server on the other side would hold them.

use crate::{Config, Envelope, Limits, Listener, Reply, Session, Step};

fn config() -> Config {
    Config {
        hostname: "mail.example.org".to_owned(),
        limits: Limits {
            message_size: 100,
            recipients: 2,
            messages: 2,
            errors: 4,
            idle_commands: 6,
        },
        starttls: true,
        listener: Listener::Inbound,
    }
}

/// Plays the caller: accepts every recipient except those at `unknown`, stores every message.
struct Peer {
    session: Session,
    replies: Vec<Reply>,
    messages: Vec<(Envelope, Vec<u8>)>,
    current: Option<(Envelope, Vec<u8>)>,
    aborted: usize,
    closed: bool,
}

impl Peer {
    fn new() -> Self {
        Self::with(config())
    }

    fn with(config: Config) -> Self {
        let mut peer = Self {
            session: Session::new(config),
            replies: Vec::new(),
            messages: Vec::new(),
            current: None,
            aborted: 0,
            closed: false,
        };
        peer.run();
        peer
    }

    /// Sends bytes and returns the codes of the replies they caused.
    fn say(&mut self, bytes: &[u8]) -> Vec<u16> {
        let before = self.replies.len();
        self.session.input(bytes);
        self.run();
        self.replies.iter().skip(before).map(Reply::code).collect()
    }

    fn run(&mut self) {
        while let Some(step) = self.session.next_step() {
            self.carry_out(step);
        }
    }

    fn carry_out(&mut self, step: Step) {
        match step {
            Step::Send(reply) => self.replies.push(reply),
            Step::StartTls => self.session.tls_started(),
            Step::Authenticate(credentials) => {
                let outcome = if credentials.password.expose() == "right" {
                    Ok(credentials.user)
                } else {
                    Err(Reply::new(535, "5.7.8 authentication failed"))
                };
                self.session.authentication_result(outcome);
            }
            Step::CheckRecipient(address) => {
                let outcome = if address.ends_with("@unknown") {
                    Err(Reply::new(550, "5.1.1 no such user"))
                } else {
                    Ok(())
                };
                self.session.recipient_result(outcome);
            }
            Step::Begin(envelope) => self.current = Some((envelope, Vec::new())),
            Step::Data(data) => {
                let (_, stored) = self.current.as_mut().expect("data after Begin");
                stored.extend_from_slice(&data);
            }
            Step::End => {
                let message = self.current.take().expect("end after Begin");
                self.messages.push(message);
                self.session
                    .delivery_result(Reply::new(250, "2.0.0 stored"));
            }
            Step::Abort => {
                self.current = None;
                self.aborted += 1;
            }
            Step::Close => self.closed = true,
        }
    }

    fn greeted() -> Self {
        let mut peer = Self::new();
        assert_eq!(peer.say(b"EHLO client.example\r\n"), [250]);
        peer
    }

    fn in_data() -> Self {
        let mut peer = Self::greeted();
        let codes = peer.say(b"MAIL FROM:<a@b.example>\r\nRCPT TO:<u@here>\r\nDATA\r\n");
        assert_eq!(codes, [250, 250, 354]);
        peer
    }
}

fn wire(reply: Option<&Reply>) -> String {
    String::from_utf8(reply.expect("a reply").to_wire()).expect("utf8")
}

#[test]
fn greets_and_lists_its_extensions() {
    let mut peer = Peer::new();
    assert_eq!(wire(peer.replies.first()), "220 mail.example.org ESMTP\r\n");
    peer.say(b"EHLO client.example\r\n");
    assert_eq!(
        wire(peer.replies.last()),
        "250-mail.example.org\r\n250-PIPELINING\r\n250-SIZE 100\r\n250-8BITMIME\r\n\
         250-ENHANCEDSTATUSCODES\r\n250 STARTTLS\r\n"
    );
}

#[test]
fn a_pipelined_message_is_delivered_with_its_envelope() {
    let mut peer = Peer::greeted();
    let codes = peer.say(
        b"MAIL FROM:<a@b.example> SIZE=10 BODY=8BITMIME\r\nRCPT TO:<one@here>\r\n\
          RCPT TO:<two@here>\r\nDATA\r\nSubject: hi\r\n\r\n..dot\r\n.\r\nQUIT\r\n",
    );
    assert_eq!(codes, [250, 250, 250, 354, 250, 221]);
    let (envelope, data) = peer.messages.first().expect("message");
    assert_eq!(
        envelope,
        &Envelope {
            helo: "client.example".to_owned(),
            sender: Some("a@b.example".to_owned()),
            recipients: vec!["one@here".to_owned(), "two@here".to_owned()],
            tls: false,
            account: None,
        }
    );
    assert_eq!(data, b"Subject: hi\r\n\r\n.dot\r\n");
    assert!(peer.closed);
}

#[test]
fn one_byte_at_a_time_gives_the_same_conversation() {
    let script = b"EHLO c\r\nMAIL FROM:<>\r\nRCPT TO:<u@here>\r\nDATA\r\nx\r\n.\r\n";
    let mut whole = Peer::new();
    whole.say(script);
    let mut pieces = Peer::new();
    for byte in script.chunks(1) {
        pieces.say(byte);
    }
    assert_eq!(whole.replies, pieces.replies);
    assert_eq!(whole.messages, pieces.messages);
    assert_eq!(
        whole.messages.first().map(|(e, _)| e.sender.clone()),
        Some(None)
    );
}

#[test]
fn commands_out_of_order_are_refused() {
    let mut peer = Peer::new();
    assert_eq!(peer.say(b"MAIL FROM:<a@b>\r\n"), [503]);
    assert_eq!(peer.say(b"HELO c\r\n"), [250]);
    assert_eq!(peer.say(b"RCPT TO:<u@here>\r\n"), [503]);
    assert_eq!(peer.say(b"DATA\r\n"), [503]);
}

#[test]
fn an_unknown_recipient_is_refused_and_data_needs_a_known_one() {
    let mut peer = Peer::greeted();
    assert_eq!(
        peer.say(b"MAIL FROM:<a@b>\r\nRCPT TO:<x@unknown>\r\nDATA\r\n"),
        [250, 550, 503]
    );
    assert!(peer.current.is_none() && peer.messages.is_empty());
}

#[test]
fn the_bare_postmaster_address_is_passed_on_and_an_empty_recipient_is_not() {
    let mut peer = Peer::greeted();
    assert_eq!(
        peer.say(b"MAIL FROM:<>\r\nRCPT TO:<>\r\nRCPT TO:<PostMaster>\r\n"),
        [250, 501, 250]
    );
    peer.say(b"DATA\r\nx\r\n.\r\n");
    let recipients = peer.messages.first().map(|(e, _)| e.recipients.clone());
    assert_eq!(recipients, Some(vec!["postmaster".to_owned()]));
}

#[test]
fn commands_that_move_no_mail_are_limited() {
    for command in [
        &b"NOOP\r\n"[..],
        b"RSET\r\n",
        b"VRFY x\r\n",
        b"HELP\r\n",
        b"EHLO again\r\n",
    ] {
        let mut peer = Peer::greeted();
        for _ in 0..6 {
            assert!(!peer.say(command).contains(&421));
        }
        assert!(peer.say(command).contains(&421), "{command:?}");
        assert!(peer.closed);
    }
}

#[test]
fn a_delivered_message_renews_the_allowance() {
    let mut peer = Peer::greeted();
    for _ in 0..2 {
        for _ in 0..6 {
            peer.say(b"RSET\r\n");
        }
        peer.say(b"MAIL FROM:<a@b>\r\nRCPT TO:<u@here>\r\nDATA\r\nx\r\n.\r\n");
    }
    assert!(!peer.closed && peer.messages.len() == 2);
}

#[test]
fn recipients_over_the_limit_do_not_count_as_errors() {
    let mut peer = Peer::greeted();
    peer.say(b"MAIL FROM:<a@b>\r\n");
    for _ in 0..10 {
        peer.say(b"RCPT TO:<u@here>\r\n");
    }
    assert_eq!(peer.say(b"DATA\r\n"), [354]);
    assert!(!peer.closed);
}

#[test]
fn addresses_that_only_quoting_could_carry_are_refused() {
    for sender in [
        "<\"ceo@bank.example>\"@evil.example>",
        "<\"a,b\"@c>",
        "<\"a\\\"b\"@c>",
        "<\"a@b\"@c>",
    ] {
        let mut peer = Peer::greeted();
        let line = format!("MAIL FROM:{sender}\r\n");
        let codes = peer.say(line.as_bytes());
        assert!(codes == [553] || codes == [501], "{sender}: {codes:?}");
    }
}

#[test]
fn reset_and_a_new_hello_forget_the_transaction() {
    for forget in [&b"RSET\r\n"[..], b"EHLO again\r\n"] {
        let mut peer = Peer::greeted();
        peer.say(b"MAIL FROM:<a@b>\r\nRCPT TO:<u@here>\r\n");
        peer.say(forget);
        assert_eq!(peer.say(b"DATA\r\n"), [503]);
    }
}

#[test]
fn the_limits_hold() {
    let mut peer = Peer::greeted();
    assert_eq!(peer.say(b"MAIL FROM:<a@b> SIZE=101\r\n"), [552]);
    let codes = peer
        .say(b"MAIL FROM:<a@b>\r\nRCPT TO:<a@here>\r\nRCPT TO:<b@here>\r\nRCPT TO:<c@here>\r\n");
    assert_eq!(codes, [250, 250, 250, 452]);
    assert_eq!(peer.say(b"DATA\r\n"), [354]);
    let mut big = b"xxxxxxxxxxxxxxxxxxxxxxxxxxxx\r\n".repeat(4);
    big.extend_from_slice(b".\r\n");
    assert_eq!(peer.say(&big), [552]);
    assert_eq!((peer.aborted, peer.messages.len()), (1, 0));
}

#[test]
fn a_connection_may_only_send_so_many_messages() {
    let mut peer = Peer::greeted();
    for _ in 0..2 {
        let codes = peer.say(b"MAIL FROM:<a@b>\r\nRCPT TO:<u@here>\r\nDATA\r\nx\r\n.\r\n");
        assert_eq!(codes, [250, 250, 354, 250]);
    }
    assert_eq!(peer.say(b"MAIL FROM:<a@b>\r\n"), [421]);
    assert!(peer.closed);
}

#[test]
fn too_many_refused_commands_close_the_connection() {
    let mut peer = Peer::new();
    let codes = peer.say(b"A\r\nB\r\nC\r\nD\r\nNOOP\r\n");
    assert_eq!(codes, [500, 500, 500, 500, 421]);
    assert!(peer.closed);
    assert!(peer.say(b"NOOP\r\n").is_empty());
}

#[test]
fn a_bare_line_end_in_a_command_closes_without_running_it() {
    for bytes in [&b"EHLO c\nMAIL FROM:<a@b>\r\n"[..], b"EHLO c\rQUIT\r\n"] {
        let mut peer = Peer::new();
        assert_eq!(peer.say(bytes), [500]);
        assert!(peer.closed);
    }
}

#[test]
fn a_smuggled_end_of_data_does_not_start_a_second_message() {
    for ending in [
        &b"\n.\n"[..],
        b"\n.\r\n",
        b"\r\n.\n",
        b"\r.\r",
        b"\r\n.\r\r\n",
    ] {
        let mut peer = Peer::in_data();
        let mut stream = b"first".to_vec();
        stream.extend_from_slice(ending);
        stream.extend_from_slice(b"MAIL FROM:<evil@b>\r\nRCPT TO:<u@here>\r\nDATA\r\n");
        assert!(peer.say(&stream).is_empty(), "{ending:?}");
        assert_eq!(peer.say(b"\r\n.\r\n"), [554], "{ending:?}");
        assert!(peer.messages.is_empty() && peer.aborted == 1, "{ending:?}");
    }
}

#[test]
fn commands_sent_in_the_clear_after_starttls_are_dropped() {
    let mut peer = Peer::greeted();
    let codes = peer.say(b"STARTTLS\r\nMAIL FROM:<injected@b>\r\n");
    assert_eq!(codes, [220]);
    assert_eq!(peer.say(b"MAIL FROM:<a@b>\r\n"), [503], "EHLO again first");
    assert_eq!(peer.say(b"EHLO c\r\n"), [250]);
    assert!(!wire(peer.replies.last()).contains("STARTTLS"));
    assert_eq!(peer.say(b"STARTTLS\r\n"), [503]);
    peer.say(b"MAIL FROM:<a@b>\r\nRCPT TO:<u@here>\r\nDATA\r\nx\r\n.\r\n");
    assert_eq!(peer.messages.first().map(|(e, _)| e.tls), Some(true));
}

#[test]
fn nothing_is_read_while_an_answer_is_awaited() {
    let mut session = Session::new(config());
    session.next_step();
    session.input(b"EHLO c\r\nMAIL FROM:<a@b>\r\nRCPT TO:<u@here>\r\nDATA\r\n");
    let waiting = std::iter::from_fn(|| session.next_step())
        .find(|step| matches!(step, Step::CheckRecipient(_)));
    assert!(waiting.is_some());
    assert_eq!(session.next_step(), None);
    session.recipient_result(Ok(()));
    let codes: Vec<u16> = std::iter::from_fn(|| session.next_step())
        .filter_map(|step| match step {
            Step::Send(reply) => Some(reply.code()),
            _ => None,
        })
        .collect();
    assert_eq!(codes, [250, 354]);
}

#[test]
fn unsupported_commands_and_parameters_are_refused() {
    for (line, code) in [
        (&b"EXPN list\r\n"[..], 502),
        (b"AUTH PLAIN AAAA\r\n", 502),
        (b"BDAT 10 LAST\r\n", 502),
        (b"MAIL FROM:<a@b> SMTPUTF8\r\n", 555),
        (b"MAIL FROM:<a@b> RET=HDRS\r\n", 555),
        (b"MAIL FROM:<a@b> NONSENSE=1\r\n", 555),
        ("MAIL FROM:<é@b>\r\n".as_bytes(), 553),
        (b"VRFY someone\r\n", 252),
        (b"MAIL FROM a@b\r\n", 501),
    ] {
        let mut peer = Peer::greeted();
        assert_eq!(peer.say(line), [code], "{}", String::from_utf8_lossy(line));
    }
}

#[test]
fn any_input_leaves_the_session_consistent() {
    use std::hash::{BuildHasher, Hasher, RandomState};
    let words: [&[u8]; 12] = [
        b"EHLO c",
        b"MAIL FROM:<a@b>",
        b"RCPT TO:<u@here>",
        b"DATA",
        b".",
        b"\r\n",
        b"\r",
        b"\n",
        b"STARTTLS",
        b"RSET",
        b" ",
        b"\0",
    ];
    let seed = RandomState::new();
    for round in 0..500_u64 {
        let mut peer = Peer::new();
        for position in 0..40_u64 {
            let mut hasher = seed.build_hasher();
            hasher.write_u64(round * 1_000 + position);
            let pick = usize::try_from(hasher.finish() % 24).expect("small");
            peer.say(words.get(pick).copied().unwrap_or(b"\r\n"));
        }
        assert!(peer.messages.iter().all(|(e, _)| !e.recipients.is_empty()));
    }
}

fn submission_config() -> Config {
    let base = config();
    Config {
        listener: Listener::Submission,
        limits: Limits {
            errors: 10,
            ..base.limits
        },
        ..base
    }
}

/// Submission over TLS, greeted; every password but "right" is wrong.
fn submission() -> Peer {
    let mut peer = Peer::with(submission_config());
    assert_eq!(peer.say(b"EHLO client.example\r\nSTARTTLS\r\n"), [250, 220]);
    assert_eq!(peer.say(b"EHLO client.example\r\n"), [250]);
    peer
}

/// "\0me@example.org\0right" and "\0me@example.org\0wrong" as AUTH PLAIN tokens.
const RIGHT: &str = "AG1lQGV4YW1wbGUub3JnAHJpZ2h0";
const WRONG: &str = "AG1lQGV4YW1wbGUub3JnAHdyb25n";

#[test]
fn submission_offers_auth_only_over_tls() {
    let mut peer = Peer::with(submission_config());
    peer.say(b"EHLO client.example\r\n");
    assert!(!wire(peer.replies.last()).contains("AUTH"));
    assert_eq!(
        peer.say(format!("AUTH PLAIN {RIGHT}\r\n").as_bytes()),
        [538]
    );
    assert_eq!(peer.say(b"MAIL FROM:<me@example.org>\r\n"), [530]);
    assert_eq!(peer.say(b"STARTTLS\r\n"), [220]);
    peer.say(b"EHLO client.example\r\n");
    assert!(wire(peer.replies.last()).contains("250 AUTH PLAIN LOGIN"));
}

#[test]
fn port_25_offers_no_auth() {
    let mut peer = Peer::greeted();
    assert_eq!(
        peer.say(format!("AUTH PLAIN {RIGHT}\r\n").as_bytes()),
        [502]
    );
}

#[test]
fn a_signed_in_user_sends_only_as_themselves() {
    let mut peer = submission();
    assert_eq!(peer.say(b"MAIL FROM:<me@example.org>\r\n"), [530]);
    assert_eq!(
        peer.say(format!("AUTH PLAIN {WRONG}\r\n").as_bytes()),
        [535]
    );
    assert_eq!(
        peer.say(format!("AUTH PLAIN {RIGHT}\r\n").as_bytes()),
        [235]
    );
    assert_eq!(
        peer.say(format!("AUTH PLAIN {RIGHT}\r\n").as_bytes()),
        [503]
    );
    assert_eq!(peer.say(b"MAIL FROM:<someone@example.org>\r\n"), [553]);
    assert_eq!(peer.say(b"MAIL FROM:<>\r\n"), [553]);
    let codes = peer.say(
        b"MAIL FROM:<Me@Example.org>\r\nRCPT TO:<friend@elsewhere.example>\r\nDATA\r\n\
          Subject: hi\r\n\r\nbody\r\n.\r\n",
    );
    assert_eq!(codes, [250, 250, 354, 250]);
    let (envelope, _) = peer.messages.first().expect("message");
    assert_eq!(envelope.account.as_deref(), Some("me@example.org"));
    assert!(envelope.tls);
}

#[test]
fn auth_login_and_plain_without_initial_response() {
    let mut peer = submission();
    // "me@example.org", then "right".
    let codes = peer.say(b"AUTH LOGIN\r\nbWVAZXhhbXBsZS5vcmc=\r\ncmlnaHQ=\r\n");
    assert_eq!(codes, [334, 334, 235]);

    let mut peer = submission();
    assert_eq!(peer.say(b"AUTH PLAIN\r\n"), [334]);
    assert_eq!(peer.say(format!("{RIGHT}\r\n").as_bytes()), [235]);
}

#[test]
fn a_cancelled_or_garbled_exchange_is_refused_and_commands_go_on() {
    let mut peer = submission();
    assert_eq!(peer.say(b"AUTH LOGIN\r\n*\r\n"), [334, 501]);
    assert_eq!(peer.say(b"AUTH PLAIN not-base64\r\n"), [501]);
    assert_eq!(peer.say(b"AUTH CRAM-MD5\r\n"), [504]);
    assert_eq!(peer.say(b"NOOP\r\n"), [250]);
}

#[test]
fn repeated_failures_close_the_connection() {
    let mut peer = submission();
    let wrong = format!("AUTH PLAIN {WRONG}\r\n");
    for _ in 0..9 {
        assert_eq!(peer.say(wrong.as_bytes()), [535]);
    }
    assert_eq!(peer.say(wrong.as_bytes()), [535, 421]);
    assert!(peer.closed);
}
