//! The expiry of a certificate, read from its DER (RFC 5280 section 4.1): just enough of the
//! structure to reach `validity.notAfter`, so the monitors need no X.509 crate (D-204).

/// DER tags this reader meets.
const SEQUENCE: u8 = 0x30;
const EXPLICIT_VERSION: u8 = 0xa0;
const UTC_TIME: u8 = 0x17;
const GENERALIZED_TIME: u8 = 0x18;

/// The Unix time a certificate stops being valid, or `None` if the DER cannot be read.
#[must_use]
pub fn not_after(der: &[u8]) -> Option<i64> {
    let (certificate, _) = element(der, SEQUENCE)?;
    let (mut tbs, _) = element(certificate, SEQUENCE)?;
    if tbs.first() == Some(&EXPLICIT_VERSION) {
        tbs = any(tbs)?.1;
    }
    // serialNumber, signature, issuer; then validity.
    for _ in 0..3 {
        tbs = any(tbs)?.1;
    }
    let (validity, _) = element(tbs, SEQUENCE)?;
    let (_, after_before) = any(validity)?;
    let (tag, value, _) = tlv(after_before)?;
    match tag {
        UTC_TIME => utc_time(value),
        GENERALIZED_TIME => generalized_time(value),
        _ => None,
    }
}

/// One element with the expected tag: its contents and what follows it.
fn element(input: &[u8], expected: u8) -> Option<(&[u8], &[u8])> {
    let (tag, value, rest) = tlv(input)?;
    (tag == expected).then_some((value, rest))
}

/// One element of any tag.
fn any(input: &[u8]) -> Option<(&[u8], &[u8])> {
    let (_, value, rest) = tlv(input)?;
    Some((value, rest))
}

/// Tag, contents and the rest. Lengths up to four bytes long, as a certificate needs.
fn tlv(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, input) = input.split_first()?;
    let (&first, mut input) = input.split_first()?;
    let length = if first < 0x80 {
        usize::from(first)
    } else {
        let count = usize::from(first & 0x7f);
        if count == 0 || count > 4 {
            return None;
        }
        let (bytes, rest) = input.split_at_checked(count)?;
        input = rest;
        bytes
            .iter()
            .fold(0_usize, |length, byte| (length << 8) | usize::from(*byte))
    };
    let (value, rest) = input.split_at_checked(length)?;
    Some((tag, value, rest))
}

/// `YYMMDDHHMMSSZ`; years 50 to 99 are 19xx (RFC 5280 section 4.1.2.5.1).
fn utc_time(value: &[u8]) -> Option<i64> {
    let text = std::str::from_utf8(value).ok()?.strip_suffix('Z')?;
    let short = number(text.get(0..2)?)?;
    let year = if short >= 50 {
        1900 + short
    } else {
        2000 + short
    };
    moment(year, text.get(2..)?)
}

/// `YYYYMMDDHHMMSSZ`.
fn generalized_time(value: &[u8]) -> Option<i64> {
    let text = std::str::from_utf8(value).ok()?.strip_suffix('Z')?;
    moment(number(text.get(0..4)?)?, text.get(4..)?)
}

/// Unix time of `year` and `MMDDHHMMSS`.
fn moment(year: i64, rest: &str) -> Option<i64> {
    if rest.len() != 10 {
        return None;
    }
    let field = |at: usize| rest.get(at..at + 2).and_then(number);
    let (month, day) = (field(0)?, field(2)?);
    let (hour, minute, second) = (field(4)?, field(6)?, field(8)?);
    let valid = (1..=12).contains(&month)
        && (1..=31).contains(&day)
        && hour < 24
        && minute < 60
        && second < 61;
    valid.then(|| days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second)
}

fn number(digits: &str) -> Option<i64> {
    if digits.bytes().all(|byte| byte.is_ascii_digit()) {
        digits.parse().ok()
    } else {
        None
    }
}

/// Days since 1970-01-01 of a date in the proleptic Gregorian calendar (H. Hinnant's method).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let shifted_month = (month + 9) % 12;
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A certificate's outline: version, serial, algorithm, issuer, then `validity`.
    fn certificate(not_after: (u8, &[u8])) -> Vec<u8> {
        let wrap = |tag: u8, body: &[u8]| {
            let mut out = vec![tag, u8::try_from(body.len()).unwrap_or(0)];
            out.extend_from_slice(body);
            out
        };
        let before = wrap(UTC_TIME, b"250101000000Z");
        let after = wrap(not_after.0, not_after.1);
        let validity = wrap(SEQUENCE, &[before, after].concat());
        let tbs = [
            wrap(EXPLICIT_VERSION, &wrap(0x02, &[2])),
            wrap(0x02, &[1, 2, 3]),
            wrap(SEQUENCE, &[0x06, 0x01, 0x2a]),
            wrap(SEQUENCE, &[]),
            validity,
        ]
        .concat();
        wrap(SEQUENCE, &wrap(SEQUENCE, &tbs))
    }

    #[test]
    fn reads_both_time_forms() {
        let utc = certificate((UTC_TIME, b"270219120000Z"));
        assert_eq!(not_after(&utc), Some(1_803_038_400));
        let generalized = certificate((GENERALIZED_TIME, b"20500101000000Z"));
        assert_eq!(not_after(&generalized), Some(2_524_608_000));
        let last_century = certificate((UTC_TIME, b"991231235959Z"));
        assert_eq!(not_after(&last_century), Some(946_684_799));
    }

    #[test]
    fn refuses_what_is_not_a_certificate() {
        assert_eq!(not_after(&[]), None);
        assert_eq!(not_after(&[SEQUENCE, 0x85, 0, 0, 0, 0, 1]), None);
        assert_eq!(not_after(&certificate((UTC_TIME, b"271319120000Z"))), None);
        assert_eq!(not_after(&certificate((UTC_TIME, b"2702191200+0"))), None);
        assert_eq!(not_after(&certificate((0x04, b"270219120000Z"))), None);
        let whole = certificate((UTC_TIME, b"270219120000Z"));
        for cut in 0..whole.len() {
            assert_eq!(not_after(whole.get(..cut).unwrap_or_default()), None);
        }
    }
}
