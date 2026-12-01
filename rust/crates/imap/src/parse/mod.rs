//! From the bytes of one command, as [`crate::Scanner`] cut them, to a [`Command`].
//!
//! The whole input must be one command ending in CR LF; anything else is refused. Nothing is
//! guessed or repaired.

mod command;
mod fetch;
mod search;
mod values;

use crate::chars;

pub use command::command;

/// The input is not a command this server understands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invalid;

pub(crate) type Parsed<T> = Result<T, Invalid>;

/// What has not been read yet.
pub(crate) struct Input<'a> {
    rest: &'a [u8],
}

impl<'a> Input<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self { rest: bytes }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.rest.is_empty()
    }

    pub(crate) fn peek(&self) -> Option<u8> {
        self.rest.first().copied()
    }

    /// Reads `expected` if it comes next, in any case.
    pub(crate) fn accept(&mut self, expected: &str) -> bool {
        let matched = self
            .rest
            .get(..expected.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(expected.as_bytes()));
        if matched {
            self.rest = self.rest.get(expected.len()..).unwrap_or_default();
        }
        matched
    }

    pub(crate) fn expect(&mut self, expected: &str) -> Parsed<()> {
        if self.accept(expected) {
            Ok(())
        } else {
            Err(Invalid)
        }
    }

    /// The single space that separates arguments.
    pub(crate) fn space(&mut self) -> Parsed<()> {
        self.expect(" ")
    }

    pub(crate) fn take_while(&mut self, mut wanted: impl FnMut(u8) -> bool) -> &'a [u8] {
        let length = self
            .rest
            .iter()
            .position(|&byte| !wanted(byte))
            .unwrap_or(self.rest.len());
        let (taken, rest) = self.rest.split_at_checked(length).unwrap_or_default();
        self.rest = rest;
        taken
    }

    /// At least one byte of the kind wanted.
    pub(crate) fn take_some(&mut self, wanted: impl Fn(u8) -> bool) -> Parsed<&'a [u8]> {
        let taken = self.take_while(wanted);
        if taken.is_empty() {
            Err(Invalid)
        } else {
            Ok(taken)
        }
    }

    pub(crate) fn take(&mut self, length: usize) -> Parsed<&'a [u8]> {
        let (taken, rest) = self.rest.split_at_checked(length).ok_or(Invalid)?;
        self.rest = rest;
        Ok(taken)
    }

    pub(crate) fn atom(&mut self) -> Parsed<String> {
        let bytes = self.take_some(chars::is_atom)?;
        Ok(String::from_utf8_lossy(bytes).into_owned())
    }

    /// `item *(SP item) ")"`, the opening parenthesis already read.
    pub(crate) fn list<T>(
        &mut self,
        mut item: impl FnMut(&mut Self) -> Parsed<T>,
    ) -> Parsed<Vec<T>> {
        let mut items = vec![item(self)?];
        while !self.accept(")") {
            self.space()?;
            items.push(item(self)?);
        }
        Ok(items)
    }

    /// As [`Input::list`], but `()` is allowed too.
    pub(crate) fn list_or_empty<T>(
        &mut self,
        item: impl FnMut(&mut Self) -> Parsed<T>,
    ) -> Parsed<Vec<T>> {
        if self.accept(")") {
            Ok(Vec::new())
        } else {
            self.list(item)
        }
    }
}

#[cfg(test)]
mod tests;
