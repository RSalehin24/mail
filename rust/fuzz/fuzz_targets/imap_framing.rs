//! The command scanner against the framing library, fed exactly as the connection feeds it:
//! one command at a time. Wherever the scanner says a command ended, the library must have
//! acted on it; before that the library must still be waiting. A disagreement would let a
//! client smuggle commands or make the server buffer without limit. The first byte sets the
//! piece size.
#![no_main]

use imap_next::imap_types::core::Text;
use imap_next::imap_types::response::{CommandContinuationRequest, Status};
use imap_next::server::{Event, Options, Server};
use imap_next::{Interrupt, Io, State};
use libfuzzer_sys::fuzz_target;
use mailadmin_imap::{Expecting, Scanned, Scanner, Session};

/// Small enough for the fuzzer to announce literals on both sides of it.
const LARGEST: u32 = 4096;

struct Connection {
    server: Server,
    expecting: Expecting,
    signed_in: bool,
}

impl Connection {
    /// Runs the library until it wants input; returns how many commands or errors came out.
    fn pump(&mut self) -> usize {
        let mut acted = 0;
        loop {
            match self.server.next() {
                Ok(event) => acted += self.handle(event),
                Err(Interrupt::Io(Io::Output(_))) => {}
                Err(Interrupt::Io(Io::NeedMoreInput)) => return acted,
                Err(Interrupt::Error(_)) => acted += 1,
            }
        }
    }

    fn handle(&mut self, event: Event) -> usize {
        match event {
            Event::CommandReceived { .. } => 1,
            Event::CommandAuthenticateReceived { .. } => {
                let request = CommandContinuationRequest::base64(Vec::new());
                let _ = self.server.authenticate_continue(request);
                self.expecting = Expecting::Reply;
                1
            }
            Event::AuthenticateDataReceived { .. } => {
                if let Ok(status) = Status::ok(None, None, "ok") {
                    let _ = self.server.authenticate_finish(status);
                }
                self.signed_in = true;
                self.expecting = Expecting::Command;
                1
            }
            Event::IdleCommandReceived { .. } => {
                let request = CommandContinuationRequest::basic(None, Text::unvalidated("idling"));
                if let Ok(request) = request {
                    let _ = self.server.idle_accept(request);
                }
                self.expecting = Expecting::Reply;
                1
            }
            Event::IdleDoneReceived => {
                self.expecting = if self.signed_in {
                    Expecting::Command
                } else {
                    Expecting::StrangersCommand
                };
                1
            }
            Event::GreetingSent { .. } | Event::ResponseSent { .. } => 0,
        }
    }
}

fuzz_target!(|input: &[u8]| {
    let [piece, who, stream @ ..] = input else {
        return;
    };
    let mut options = Options::default();
    options.max_literal_size = LARGEST;
    options.max_command_size = 1024 * 1024;
    let signed_in = who % 2 == 1;
    let mut connection = Connection {
        server: Server::new(options, Session::greeting()),
        expecting: if signed_in {
            Expecting::Command
        } else {
            Expecting::StrangersCommand
        },
        signed_in,
    };
    connection.pump();
    let mut scanner = Scanner::new(u64::from(LARGEST));
    for chunk in stream.chunks(usize::from(*piece).max(1)) {
        let mut rest = chunk;
        while !rest.is_empty() {
            let (used, scanned) = scanner.take(rest, connection.expecting);
            if scanned == Scanned::Refused {
                return;
            }
            connection.server.enqueue_input(&rest[..used]);
            rest = &rest[used..];
            let acted = connection.pump();
            match scanned {
                Scanned::Complete(_) => assert_eq!(acted, 1, "command not taken: {input:?}"),
                Scanned::More => assert_eq!(acted, 0, "command ended early: {input:?}"),
                Scanned::Refused => {}
            }
        }
    }
});
