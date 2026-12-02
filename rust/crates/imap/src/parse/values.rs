//! Strings, numbers, dates, flags and sequence sets.

use std::num::NonZeroU32;

use time::{Date, Month, OffsetDateTime};

use super::{Input, Invalid, Parsed};
use crate::chars;
use crate::command::{Bytes, Day, Flag};
use crate::sequence::{End, SequenceSet};

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const SECONDS_PER_DAY: i64 = 86_400;
const MINUTES_PER_HOUR: u32 = 60;
/// Years a reply can write with four digits (`FETCH INTERNALDATE`).
const WRITABLE_YEARS: std::ops::RangeInclusive<i32> = 1..=9999;

impl Input<'_> {
    pub(crate) fn number(&mut self) -> Parsed<u32> {
        let digits = self.take_some(|byte| byte.is_ascii_digit())?;
        decimal(digits)
    }

    pub(crate) fn nonzero(&mut self) -> Parsed<u32> {
        self.number()
            .and_then(|number| NonZeroU32::new(number).ok_or(Invalid))
            .map(NonZeroU32::get)
    }

    /// Exactly `fewest` to `most` digits.
    fn digits(&mut self, fewest: usize, most: usize) -> Parsed<u32> {
        let mut seen = 0;
        let digits = self.take_while(|byte| {
            seen += 1;
            byte.is_ascii_digit() && seen <= most
        });
        if digits.len() < fewest {
            return Err(Invalid);
        }
        decimal(digits)
    }

    /// A quoted string, the opening quote already read.
    pub(crate) fn quoted(&mut self) -> Parsed<Bytes> {
        let mut value = Vec::new();
        loop {
            let plain =
                self.take_while(|byte| chars::is_text(byte) && !matches!(byte, b'"' | b'\\'));
            value.extend_from_slice(plain);
            if self.accept("\"") {
                return Ok(value);
            }
            self.expect("\\")?;
            match self.take(1)? {
                [escaped @ (b'"' | b'\\')] => value.push(*escaped),
                _ => return Err(Invalid),
            }
        }
    }

    /// A literal, the opening brace already read: `n}` or `n+}`, CR LF and `n` bytes.
    fn literal(&mut self) -> Parsed<Bytes> {
        let length = self.number()?;
        // `+` only says that the client did not wait; the scanner has dealt with that.
        self.accept("+");
        self.expect("}\r\n")?;
        let data = self.take(usize::try_from(length).map_err(|_| Invalid)?)?;
        if data.contains(&0) {
            return Err(Invalid);
        }
        Ok(data.to_vec())
    }

    pub(crate) fn string(&mut self) -> Parsed<Bytes> {
        if self.accept("\"") {
            self.quoted()
        } else {
            self.expect("{")?;
            self.literal()
        }
    }

    pub(crate) fn nstring(&mut self) -> Parsed<Option<Bytes>> {
        if self.accept("NIL") {
            Ok(None)
        } else {
            self.string().map(Some)
        }
    }

    /// A word of `kind` characters, or a string.
    fn word_or_string(&mut self, kind: fn(u8) -> bool) -> Parsed<Bytes> {
        let word = self.take_while(kind);
        if word.is_empty() {
            self.string()
        } else {
            Ok(word.to_vec())
        }
    }

    pub(crate) fn astring(&mut self) -> Parsed<Bytes> {
        self.word_or_string(chars::is_astring)
    }

    pub(crate) fn list_mailbox(&mut self) -> Parsed<Bytes> {
        self.word_or_string(chars::is_list)
    }

    pub(crate) fn flag(&mut self) -> Parsed<Flag> {
        if !self.accept("\\") {
            return self.atom().map(Flag::Keyword);
        }
        let name = self.atom()?;
        Ok(match name.to_ascii_lowercase().as_str() {
            "answered" => Flag::Answered,
            "deleted" => Flag::Deleted,
            "draft" => Flag::Draft,
            "flagged" => Flag::Flagged,
            "seen" => Flag::Seen,
            _ => Flag::Extension,
        })
    }

    /// `*` or a number above zero.
    fn end(&mut self) -> Parsed<End> {
        if self.accept("*") {
            Ok(End::Largest)
        } else {
            self.nonzero().map(End::Number)
        }
    }

    pub(crate) fn sequence_set(&mut self) -> Parsed<SequenceSet> {
        let mut ranges = Vec::new();
        loop {
            let first = self.end()?;
            let second = if self.accept(":") { self.end()? } else { first };
            ranges.push((first, second));
            if !self.accept(",") {
                return Ok(SequenceSet { ranges });
            }
        }
    }

    fn month(&mut self) -> Parsed<Month> {
        let at = MONTHS
            .iter()
            .position(|name| self.accept(name))
            .ok_or(Invalid)?;
        let number = u8::try_from(at + 1).map_err(|_| Invalid)?;
        Month::try_from(number).map_err(|_| Invalid)
    }

    /// `-Mon-yyyy`, after the day.
    fn date_of(&mut self, day: u32) -> Parsed<Date> {
        self.expect("-")?;
        let month = self.month()?;
        self.expect("-")?;
        let year = i32::try_from(self.digits(4, 4)?).map_err(|_| Invalid)?;
        let day = u8::try_from(day).map_err(|_| Invalid)?;
        Date::from_calendar_date(year, month, day).map_err(|_| Invalid)
    }

    /// The date of a search key, bare or quoted.
    pub(crate) fn day(&mut self) -> Parsed<Day> {
        let quoted = self.accept("\"");
        let day = self.digits(1, 2)?;
        let date = self.date_of(day)?;
        if quoted {
            self.expect("\"")?;
        }
        Ok((date.year(), u8::from(date.month()), date.day()))
    }

    /// `HH:MM:SS` as seconds after midnight.
    fn time_of_day(&mut self) -> Parsed<i64> {
        let hour = self.digits(2, 2)?;
        self.expect(":")?;
        let minute = self.digits(2, 2)?;
        self.expect(":")?;
        let second = self.digits(2, 2)?;
        if hour > 23 || minute > 59 || second > 59 {
            return Err(Invalid);
        }
        Ok(i64::from(hour * 3600 + minute * 60 + second))
    }

    /// `+hhmm` as seconds east of UTC.
    fn zone(&mut self) -> Parsed<i64> {
        let sign = if self.accept("+") {
            1
        } else {
            self.expect("-")?;
            -1
        };
        let hours = i64::from(self.digits(2, 2)?);
        let minutes = self.digits(2, 2)?;
        if minutes >= MINUTES_PER_HOUR {
            return Err(Invalid);
        }
        let minutes = i64::from(minutes);
        let offset = hours * 3600 + minutes * 60;
        if offset >= SECONDS_PER_DAY {
            return Err(Invalid);
        }
        Ok(sign * offset)
    }

    /// The date and time of `APPEND`, the opening quote already read, as Unix time.
    pub(crate) fn date_time(&mut self) -> Parsed<i64> {
        // A day below 10 is written with a space in front.
        let day = if self.accept(" ") {
            self.digits(1, 1)?
        } else {
            self.digits(2, 2)?
        };
        let date = self.date_of(day)?;
        self.space()?;
        let seconds = self.time_of_day()?;
        self.space()?;
        let offset = self.zone()?;
        self.expect("\"")?;
        let midnight = date.midnight().assume_utc().unix_timestamp();
        let unix = midnight + seconds - offset;
        // In UTC the moment must still be one a reply can write, or it would read as 1970.
        let year = OffsetDateTime::from_unix_timestamp(unix)
            .map_err(|_| Invalid)?
            .year();
        if !WRITABLE_YEARS.contains(&year) {
            return Err(Invalid);
        }
        Ok(unix)
    }
}

fn decimal(digits: &[u8]) -> Parsed<u32> {
    digits.iter().try_fold(0_u32, |number, &digit| {
        number
            .checked_mul(10)
            .and_then(|number| number.checked_add(u32::from(digit - b'0')))
            .ok_or(Invalid)
    })
}
