//! What the parser takes and what it refuses.

use super::command;
use crate::command::{CommandBody, SearchKey};
use crate::sequence::{End, SequenceSet};

fn body(line: &str) -> CommandBody {
    let parsed = command(format!("a {line}\r\n").as_bytes());
    parsed.unwrap_or_else(|_| panic!("refused: {line}")).body
}

fn refused(line: &[u8]) -> bool {
    command(line).is_err()
}

#[test]
fn the_tag_is_kept_as_written() {
    let parsed = command(b"A.1] noop\r\n").expect("command");
    assert_eq!(parsed.tag.as_str(), "A.1]");
    assert_eq!(parsed.body, CommandBody::Noop);
}

#[test]
fn strings_are_atoms_quoted_or_literals() {
    for line in [
        "LOGIN user pw",
        "LOGIN \"user\" \"pw\"",
        "LOGIN {4}\r\nuser {2+}\r\npw",
    ] {
        let CommandBody::Login { username, password } = body(line) else {
            panic!("{line}");
        };
        assert_eq!(
            (username.as_slice(), password.expose().as_slice()),
            (&b"user"[..], &b"pw"[..])
        );
    }
    let CommandBody::Select(name) = body("SELECT \"a \\\"b\\\\\\\" c\"") else {
        panic!("select");
    };
    assert_eq!(name, b"a \"b\\\" c");
}

#[test]
fn id_takes_pairs_with_the_trailing_space_some_clients_send() {
    for line in [
        "ID NIL",
        "ID ()",
        "ID ( )",
        "ID (\"name\" \"x\" \"os\" NIL)",
        "ID (\"name\" \"x\" )",
    ] {
        assert_eq!(body(line), CommandBody::Id, "{line}");
    }
    for line in [
        &b"a ID (\"name\")\r\n"[..],
        b"a ID (name \"x\")\r\n",
        b"a ID (\"a\" \"b\"  )\r\n",
        b"a ID (\"a\" \"b\"\"c\" \"d\")\r\n",
    ] {
        assert!(refused(line), "{line:?}");
    }
}

#[test]
fn sequence_sets_keep_their_ranges() {
    let CommandBody::UidExpunge(set) = body("UID EXPUNGE 4:2,7,9:*,*") else {
        panic!("expunge");
    };
    let n = End::Number;
    assert_eq!(
        set,
        SequenceSet {
            ranges: vec![
                (n(4), n(2)),
                (n(7), n(7)),
                (n(9), End::Largest),
                (End::Largest, End::Largest),
            ]
        }
    );
}

#[test]
fn append_dates_are_read_with_their_zone() {
    for (written, unix) in [
        ("01-Dec-2025 00:00:00 +0000", 1_764_547_200),
        (" 1-dec-2025 06:00:00 +0600", 1_764_547_200),
        ("30-Nov-2025 23:00:00 -0100", 1_764_547_200),
        ("29-Feb-2024 00:00:00 +0000", 1_709_164_800),
    ] {
        let CommandBody::Append { date, .. } = body(&format!("APPEND x \"{written}\" {{1}}\r\ny"))
        else {
            panic!("append");
        };
        assert_eq!(date, Some(unix), "{written}");
    }
    for written in [
        "29-Feb-2025 00:00:00 +0000",
        "01-Dec-2025 24:00:00 +0000",
        "01-Dec-2025 00:00:60 +0000",
        "1-Dec-2025 00:00:00 +0000",
        "01-Dec-2025 00:00:00 +2400",
        "01-Dec-2025 00:00:00 +0075",
        "31-Dec-9999 23:59:59 -2359",
        "01-Jan-0001 00:00:00 +0100",
        "01-Dec-2025 00:00:00",
    ] {
        let line = format!("a APPEND x \"{written}\" {{1}}\r\ny\r\n");
        assert!(refused(line.as_bytes()), "{written}");
    }
}

#[test]
fn search_dates_may_be_quoted_and_must_exist() {
    let CommandBody::Search { keys, .. } = body("SEARCH SINCE 1-Dec-2025 ON \"02-JAN-2025\"")
    else {
        panic!("search");
    };
    assert_eq!(
        keys,
        [SearchKey::Since((2025, 12, 1)), SearchKey::On((2025, 1, 2))]
    );
    assert!(refused(b"a SEARCH SINCE 31-Nov-2025\r\n"));
}

/// Matching keys recurses, so the nesting a client can ask for is bounded.
#[test]
fn search_nesting_is_bounded() {
    let nested = |open: &str, close: &str, depth: usize| {
        format!(
            "a SEARCH {}ALL{}\r\n",
            open.repeat(depth),
            close.repeat(depth)
        )
    };
    for (open, close) in [("NOT ", ""), ("(", ")"), ("OR ALL ", "")] {
        assert!(command(nested(open, close, 8).as_bytes()).is_ok(), "{open}");
        for depth in [9, 100, 100_000] {
            assert!(
                refused(nested(open, close, depth).as_bytes()),
                "{open}{depth}"
            );
        }
    }
}

#[test]
fn authentication_data_is_strict_base64_or_equals() {
    for (line, data) in [
        ("AUTHENTICATE PLAIN", None),
        ("AUTHENTICATE plain =", Some(Vec::new())),
        ("AUTHENTICATE PLAIN AGEAYg==", Some(b"\0a\0b".to_vec())),
    ] {
        let CommandBody::Authenticate { plain, initial } = body(line) else {
            panic!("{line}");
        };
        assert!(plain);
        assert_eq!(initial.map(|data| data.expose().clone()), data, "{line}");
    }
    for line in [
        &b"a AUTHENTICATE PLAIN \r\n"[..],
        b"a AUTHENTICATE PLAIN AGEAYg\r\n",
        b"a AUTHENTICATE PLAIN a b\r\n",
    ] {
        assert!(refused(line), "{line:?}");
    }
}

#[test]
fn what_is_not_exactly_one_command_is_refused() {
    for line in [
        &b""[..],
        b"\r\n",
        b"a\r\n",
        b"a \r\n",
        b"+ NOOP\r\n",
        b"a+ NOOP\r\n",
        b" a NOOP\r\n",
        b"a  NOOP\r\n",
        b"a NOOP \r\n",
        b"a NOOP\n",
        b"a NOOP\r",
        b"a NOOP",
        b"a NOOP\r\nb NOOP\r\n",
        b"a NOOPX\r\n",
        b"a SELECT\r\n",
        b"a SELECT a b\r\n",
        b"a SELECT \"a\r\n",
        b"a SELECT \"a\\x\"\r\n",
        b"a SELECT \"\xc3\xa9\"\r\n",
        b"a SELECT {2}\r\na\0\r\n",
        b"a SELECT {3}\r\nab\r\n",
        b"a SELECT {1}\nx\r\n",
        b"a SELECT {4294967296}\r\n\r\n",
        b"a FETCH 0 FLAGS\r\n",
        b"a FETCH 1 (FLAGS\r\n",
        b"a FETCH 1 (FLAGS )\r\n",
        b"a FETCH 1 BODY[MIME]\r\n",
        b"a FETCH 1 BODY[1.]\r\n",
        b"a FETCH 1 BODY[HEADER.FIELDS ()]\r\n",
        b"a FETCH 1 BODY[]<0.0>\r\n",
        b"a FETCH 1 BINARY[1]\r\n",
        b"a STORE 1 FLAGS\r\n",
        b"a SEARCH\r\n",
        b"a SEARCH ()\r\n",
        b"a APPEND x ~{1}\r\ny\r\n",
        b"a APPEND x \"y\"\r\n",
        b"a UID NOOP\r\n",
        b"a UID  FETCH 1 FLAGS\r\n",
        b"a STARTTLS\r\n",
    ] {
        assert!(refused(line), "{:?}", String::from_utf8_lossy(line));
    }
}
