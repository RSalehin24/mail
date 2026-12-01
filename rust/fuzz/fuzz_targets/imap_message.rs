//! Any bytes as a stored message: what `FETCH` says about it must be one well-formed response,
//! so nothing in a message can be read by a client as another line of the protocol.
#![no_main]

use libfuzzer_sys::fuzz_target;

/// Reads the response as a client's tokenizer would: parentheses balance, quoted strings hold
/// no line break, literals are as long as announced, and the only line end outside them is
/// the last one.
fn well_formed(wire: &[u8]) -> bool {
    let Some(body) = wire
        .strip_prefix(b"* 1 FETCH ")
        .and_then(|rest| rest.strip_suffix(b"\r\n"))
    else {
        return false;
    };
    let mut depth = 0_usize;
    let mut at = 0;
    while let Some(&byte) = body.get(at) {
        at += 1;
        match byte {
            b'(' => depth += 1,
            b')' => match depth.checked_sub(1) {
                Some(less) => depth = less,
                None => return false,
            },
            b'"' => loop {
                match body.get(at) {
                    Some(b'"') => {
                        at += 1;
                        break;
                    }
                    Some(b'\\') if matches!(body.get(at + 1), Some(b'"' | b'\\')) => at += 2,
                    Some(&inside) if matches!(inside, 1..=0x7f) && !b"\r\n\\".contains(&inside) => {
                        at += 1;
                    }
                    _ => return false,
                }
            },
            b'{' => {
                let Some(close) = body[at..].iter().position(|&b| b == b'}') else {
                    return false;
                };
                let length = std::str::from_utf8(&body[at..at + close])
                    .ok()
                    .and_then(|digits| digits.parse::<usize>().ok());
                at += close + 1;
                let (Some(length), Some(b"\r\n")) = (length, body.get(at..at + 2)) else {
                    return false;
                };
                at += 2;
                let Some(data) = body.get(at..at + length) else {
                    return false;
                };
                if data.contains(&0) {
                    return false;
                }
                at += length;
            }
            0x20..=0x7e => {}
            _ => return false,
        }
    }
    depth == 0
}

fuzz_target!(|message: &[u8]| {
    if let Some(response) = mailadmin_imap::fuzzing::describe(message) {
        let wire = response.as_bytes();
        assert!(well_formed(wire), "{:?}", String::from_utf8_lossy(wire));
    }
});
