//! Any bytes from a client, in any pieces, through the framing and the command parser. The
//! first byte sets the piece size, the second who is sending.
#![no_main]

use libfuzzer_sys::fuzz_target;
use mailadmin_imap::{Expecting, Scanned, Scanner, parse};

/// Small enough for the fuzzer to announce literals on both sides of it.
const LARGEST: u64 = 4096;

fuzz_target!(|input: &[u8]| {
    let [piece, who, stream @ ..] = input else {
        return;
    };
    let expecting = match who % 3 {
        0 => Expecting::StrangersCommand,
        1 => Expecting::Command,
        _ => Expecting::Reply,
    };
    let mut scanner = Scanner::new(LARGEST);
    for chunk in stream.chunks(usize::from(*piece).max(1)) {
        let mut rest = chunk;
        while !rest.is_empty() {
            let (used, scanned) = scanner.take(rest, expecting);
            rest = &rest[used..];
            match scanned {
                Scanned::Complete(command) => {
                    let _ = parse::command(&command);
                }
                Scanned::Refused => return,
                Scanned::More | Scanned::Continue | Scanned::TooLarge(_) => {}
            }
        }
    }
});
