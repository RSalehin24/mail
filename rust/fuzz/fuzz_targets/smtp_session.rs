//! Arbitrary bytes, arriving in arbitrary pieces, against the SMTP session. The first byte
//! sets the piece size. Beyond "no panic", the order of message steps must always be right.
#![no_main]

use libfuzzer_sys::fuzz_target;
use mailadmin_smtp::{Config, Limits, Reply, Session, Step};

#[derive(Default)]
struct Caller {
    in_message: bool,
    size: usize,
}

const LIMITS: Limits = Limits {
    message_size: 4096,
    recipients: 5,
    messages: 5,
    errors: 10,
    idle_commands: 10,
};

impl Caller {
    fn carry_out(&mut self, session: &mut Session, step: Step) {
        match step {
            Step::Send(reply) => {
                let wire = reply.to_wire();
                assert!(wire.ends_with(b"\r\n"));
            }
            Step::StartTls => session.tls_started(),
            Step::CheckRecipient(address) => {
                let known = address.len() % 3 != 0;
                session.recipient_result(if known {
                    Ok(())
                } else {
                    Err(Reply::new(550, "5.1.1 no"))
                });
            }
            Step::Begin(envelope) => {
                assert!(!self.in_message && !envelope.recipients.is_empty());
                assert!(envelope.recipients.len() <= LIMITS.recipients);
                (self.in_message, self.size) = (true, 0);
            }
            Step::Data(data) => {
                assert!(self.in_message);
                self.size += data.len();
                assert!(self.size <= LIMITS.message_size);
            }
            Step::End => {
                assert!(self.in_message);
                self.in_message = false;
                session.delivery_result(Reply::new(250, "2.0.0 ok"));
            }
            Step::Abort => {
                assert!(self.in_message);
                self.in_message = false;
            }
            Step::Close => {}
        }
    }
}

fuzz_target!(|input: &[u8]| {
    let Some((&piece, stream)) = input.split_first() else {
        return;
    };
    let mut session = Session::new(Config {
        hostname: "mail.example.org".to_owned(),
        limits: LIMITS,
        starttls: true,
    });
    let mut caller = Caller::default();
    for chunk in stream.chunks(usize::from(piece).max(1)) {
        session.input(chunk);
        while let Some(step) = session.next_step() {
            caller.carry_out(&mut session, step);
        }
    }
});
