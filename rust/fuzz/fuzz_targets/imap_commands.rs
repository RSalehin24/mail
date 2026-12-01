//! Any bytes from a client, in any pieces, through the framing and command parser. The first
//! byte sets the piece size.
#![no_main]

use imap_next::server::{Event, Options, Server};
use imap_next::{Interrupt, Io, State};
use libfuzzer_sys::fuzz_target;
use mailadmin_imap::Session;

fn pump(server: &mut Server) {
    // Bounded: every turn consumes input or sends a queued reply.
    for _ in 0..10_000 {
        match server.next() {
            Ok(Event::CommandAuthenticateReceived { .. }) => {
                let request = imap_next::imap_types::response::CommandContinuationRequest::base64(
                    Vec::new(),
                );
                let _ = server.authenticate_continue(request);
            }
            Ok(Event::IdleCommandReceived { tag }) => {
                let status = imap_next::imap_types::response::Status::no(Some(tag), None, "no");
                if let Ok(status) = status {
                    let _ = server.idle_reject(status);
                }
            }
            Ok(_) | Err(Interrupt::Io(Io::Output(_))) => {}
            Err(Interrupt::Io(Io::NeedMoreInput)) | Err(Interrupt::Error(_)) => break,
        }
    }
}

fuzz_target!(|input: &[u8]| {
    let Some((&piece, stream)) = input.split_first() else {
        return;
    };
    let mut options = Options::default();
    options.max_literal_size = 4096;
    options.max_command_size = 8192;
    let mut server = Server::new(options, Session::greeting());
    pump(&mut server);
    for chunk in stream.chunks(usize::from(piece).max(1)) {
        server.enqueue_input(chunk);
        pump(&mut server);
    }
});
