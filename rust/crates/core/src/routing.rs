//! Where a recipient address leads before mailboxes are looked up (04-DOMAINS section 3).

/// The label of the zone Cloudflare Email Routing relays through.
const DELIVERY_LABEL: &str = "delivery";
/// Names every domain answers to, handled by the administrator's mailbox.
const ADMINISTRATIVE: [&str; 2] = ["postmaster", "abuse"];

/// A recipient after rewriting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// `<postmaster>` with no domain, which every server must accept.
    Postmaster,
    /// `postmaster@` or `abuse@` of `domain`; for the administrator if the domain is ours.
    Administrative {
        /// Lower-case domain.
        domain: String,
    },
    /// An ordinary mailbox name, without any `+tag`.
    Mailbox {
        /// Lower-case local part.
        local: String,
        /// Lower-case domain.
        domain: String,
    },
}

/// Applies the delivery-alias, plus-tag and postmaster rules. `primary` is the primary domain
/// in lower case. `None` when the text cannot name any mailbox.
#[must_use]
pub fn route(recipient: &str, primary: &str) -> Option<Route> {
    // ASCII only, so that lower-casing cannot turn a look-alike letter into an ASCII one.
    if !recipient.is_ascii() {
        return None;
    }
    let recipient = recipient.to_ascii_lowercase();
    if recipient == "postmaster" {
        return Some(Route::Postmaster);
    }
    let (local, domain) = recipient.rsplit_once('@')?;
    let local = local.split_once('+').map_or(local, |(base, _)| base);
    if local.is_empty() || domain.is_empty() {
        return None;
    }
    let domain = behind_delivery_alias(domain, primary);
    Some(if ADMINISTRATIVE.contains(&local) {
        Route::Administrative { domain }
    } else {
        Route::Mailbox {
            local: local.to_owned(),
            domain,
        }
    })
}

/// `<label>.delivery.<primary>` stands for `<label>.<primary>`, and `delivery.<primary>` for
/// the primary domain itself.
fn behind_delivery_alias(domain: &str, primary: &str) -> String {
    let Some(front) = domain
        .strip_suffix(primary)
        .and_then(|rest| rest.strip_suffix('.'))
    else {
        return domain.to_owned();
    };
    match front.split_once('.') {
        None if front == DELIVERY_LABEL => primary.to_owned(),
        Some((label, DELIVERY_LABEL)) if !label.is_empty() => format!("{label}.{primary}"),
        _ => domain.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRIMARY: &str = "example.org";

    fn mailbox(local: &str, domain: &str) -> Option<Route> {
        Some(Route::Mailbox {
            local: local.to_owned(),
            domain: domain.to_owned(),
        })
    }

    fn administrative(domain: &str) -> Option<Route> {
        Some(Route::Administrative {
            domain: domain.to_owned(),
        })
    }

    #[test]
    fn the_rewrite_table() {
        for (recipient, expected) in [
            ("mail@example.org", mailbox("mail", "example.org")),
            ("Mail@Example.ORG", mailbox("mail", "example.org")),
            ("mail+shop@example.org", mailbox("mail", "example.org")),
            ("mail+a+b@example.org", mailbox("mail", "example.org")),
            ("mail@delivery.example.org", mailbox("mail", "example.org")),
            (
                "mail@club.delivery.example.org",
                mailbox("mail", "club.example.org"),
            ),
            (
                "mail+x@Club.Delivery.example.org",
                mailbox("mail", "club.example.org"),
            ),
            (
                "mail@a.b.delivery.example.org",
                mailbox("mail", "a.b.delivery.example.org"),
            ),
            (
                "mail@delivery.other.org",
                mailbox("mail", "delivery.other.org"),
            ),
            (
                "mail@notdelivery.example.org",
                mailbox("mail", "notdelivery.example.org"),
            ),
            (
                "mail@deliveryexample.org",
                mailbox("mail", "deliveryexample.org"),
            ),
            ("postmaster", Some(Route::Postmaster)),
            ("PostMaster", Some(Route::Postmaster)),
            ("postmaster@example.org", administrative("example.org")),
            (
                "abuse+x@club.example.org",
                administrative("club.example.org"),
            ),
            (
                "Postmaster@delivery.example.org",
                administrative("example.org"),
            ),
        ] {
            assert_eq!(route(recipient, PRIMARY), expected, "{recipient}");
        }
    }

    #[test]
    fn text_that_names_no_mailbox_routes_nowhere() {
        for recipient in [
            "",
            "mail",
            "@example.org",
            "mail@",
            "+tag@example.org",
            "ma\u{131}l@example.org",
            "mail@\u{212a}.example.org",
        ] {
            assert_eq!(route(recipient, PRIMARY), None, "{recipient:?}");
        }
    }
}
