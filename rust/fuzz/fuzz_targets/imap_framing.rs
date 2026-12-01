//! The framing and the parser must agree on where a command ends, or a client could smuggle
//! one command inside another. The first byte sets the piece size. Checked: what is found does
//! not depend on how the bytes arrive; nothing is lost or invented; the unfinished command
//! stays bounded; and whatever the parser takes as one command the framing cuts as one.
#![no_main]

use libfuzzer_sys::fuzz_target;
use mailadmin_imap::{Expecting, Scanned, Scanner, parse};

/// Small enough for the fuzzer to announce literals on both sides of it.
const LARGEST: u64 = 4096;
/// Lines, small literals and one large one.
const MOST_HELD: u64 = 64 * 1024 + 256 * 1024 + LARGEST;

/// Everything found, ending after a refusal.
fn scan(stream: &[u8], piece: usize) -> Vec<Scanned> {
    let mut scanner = Scanner::new(LARGEST);
    let mut found = Vec::new();
    for chunk in stream.chunks(piece) {
        let mut rest = chunk;
        while !rest.is_empty() {
            let (used, scanned) = scanner.take(rest, Expecting::Command);
            assert!(used > 0 && used <= rest.len(), "no progress");
            assert!(scanner.pending() <= MOST_HELD, "unbounded");
            rest = &rest[used..];
            match scanned {
                Scanned::More => {}
                Scanned::Refused => {
                    found.push(Scanned::Refused);
                    return found;
                }
                other => found.push(other),
            }
        }
    }
    found
}

fuzz_target!(|input: &[u8]| {
    let Some((&piece, stream)) = input.split_first() else {
        return;
    };
    let whole = scan(stream, stream.len().max(1));
    assert_eq!(whole, scan(stream, usize::from(piece).max(1)), "{input:?}");

    // Until something is turned away, the commands are the stream, in order.
    let mut at = 0;
    for scanned in &whole {
        match scanned {
            Scanned::Complete(command) => {
                assert_eq!(stream.get(at..at + command.len()), Some(&command[..]));
                assert!(command.ends_with(b"\n"));
                at += command.len();
            }
            Scanned::TooLarge(_) | Scanned::Refused => break,
            Scanned::More | Scanned::Continue => {}
        }
    }

    if parse::command(stream).is_ok() && !whole.contains(&Scanned::Refused) {
        let commands: Vec<_> = whole
            .iter()
            .filter(|scanned| !matches!(scanned, Scanned::Continue))
            .collect();
        match commands.as_slice() {
            [Scanned::Complete(command)] => assert_eq!(command, stream),
            // The parser has no size limit of its own; the framing's applies.
            [Scanned::TooLarge(_), ..] => {}
            other => panic!("parsed as one command, framed as {other:?}: {input:?}"),
        }
    }
});
