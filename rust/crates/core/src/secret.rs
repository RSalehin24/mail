use std::fmt;

/// Text that must never appear in logs, error messages or API responses.
///
/// `Debug` and `Display` print a fixed mask; the value is only reachable through
/// [`Secret::expose`], so every use of the real value is visible in a code search.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret<T>(T);

const MASK: &str = "***";

impl<T> Secret<T> {
    /// Wraps a value.
    pub fn new(value: T) -> Self {
        Self(value)
    }

    /// Returns the wrapped value; call only where the real value is required.
    pub fn expose(&self) -> &T {
        &self.0
    }
}

impl<T> fmt::Debug for Secret<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(MASK)
    }
}

impl<T> fmt::Display for Secret<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(MASK)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn debug_and_display_hide_the_value() {
        let secret = Secret::new(String::from("hunter2"));
        assert_eq!(format!("{secret:?}"), "***");
        assert_eq!(format!("{secret}"), "***");
    }

    #[test]
    fn expose_returns_the_value() {
        assert_eq!(Secret::new(7_u32).expose(), &7);
    }

    #[test]
    fn nested_debug_keeps_the_mask() {
        let wrapped = Some(Secret::new("token"));
        assert_eq!(format!("{wrapped:?}"), "Some(***)");
    }

    proptest! {
        #[test]
        fn formatting_never_contains_the_value(value in "[a-zA-Z0-9]{8,40}") {
            let secret = Secret::new(value.clone());
            let debug = format!("{secret:?}");
            let display = format!("{secret}");
            prop_assert!(!debug.contains(&value));
            prop_assert!(!display.contains(&value));
        }
    }
}
