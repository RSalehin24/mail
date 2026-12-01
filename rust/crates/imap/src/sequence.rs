//! Which messages a sequence set names. Sets are tested for membership and never expanded:
//! a client may write `1:4294967295`.

/// One end of a range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// A sequence number or UID, never zero.
    Number(u32),
    /// `*`: the largest there is.
    Largest,
}

/// The ranges a client named; a single number is a range of one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceSet {
    /// The ends as written, in either order.
    pub ranges: Vec<(End, End)>,
}

/// Whether `set` names `number`, where `*` stands for `largest`.
pub(crate) fn contains(set: &SequenceSet, number: u32, largest: u32) -> bool {
    let value = |end: End| match end {
        End::Number(value) => value,
        End::Largest => largest,
    };
    // The ends may come in either order (RFC 3501 section 9, seq-range).
    set.ranges.iter().any(|&(first, second)| {
        let (first, second) = (value(first), value(second));
        (first.min(second)..=first.max(second)).contains(&number)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::Input;

    fn set(text: &str) -> SequenceSet {
        Input::new(text.as_bytes())
            .sequence_set()
            .expect("sequence set")
    }

    fn members(text: &str, largest: u32) -> Vec<u32> {
        let set = set(text);
        (1..=10)
            .filter(|&number| contains(&set, number, largest))
            .collect()
    }

    #[test]
    fn singles_ranges_reversed_ranges_and_the_star() {
        assert_eq!(members("2", 5), [2]);
        assert_eq!(members("2:4,7", 9), [2, 3, 4, 7]);
        assert_eq!(members("4:2", 9), [2, 3, 4]);
        assert_eq!(members("*", 5), [5]);
        assert_eq!(members("3:*", 5), [3, 4, 5]);
        // `n:*` with n past the end still names the last message.
        assert_eq!(members("9:*", 5), [5, 6, 7, 8, 9]);
        assert_eq!(members("1:4294967295", 3).len(), 10);
        assert!(members("*", 0).is_empty());
    }
}
