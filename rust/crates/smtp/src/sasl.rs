//! `AUTH PLAIN` (RFC 4616) and `AUTH LOGIN` (the de facto Outlook mechanism) for submission:
//! turning the client's base64 lines into a name and a password.

use mailadmin_core::{Secret, decode_base64};
use smtp_proto::{AUTH_LOGIN, AUTH_PLAIN};

use crate::Reply;

/// What a client signs in with. The password is never shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credentials {
    /// The name given, as written.
    pub user: String,
    /// The password.
    pub password: Secret<String>,
}

/// Where an exchange that needs more lines stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Exchange {
    /// `AUTH PLAIN` without an initial response: the whole token comes next.
    Plain,
    /// `AUTH LOGIN`: the name comes next.
    LoginUser,
    /// `AUTH LOGIN`: the password comes next.
    LoginPassword(String),
}

/// What to do with the client's latest word.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    /// Check these.
    Done(Credentials),
    /// Send `334 <prompt>` and wait for the next line.
    Ask(&'static str, Exchange),
    /// Refuse with this reply; the exchange is over.
    Refused(Reply),
}

/// `334` prompts of `AUTH LOGIN`: "Username:" and "Password:" in base64.
const USERNAME_PROMPT: &str = "VXNlcm5hbWU6";
const PASSWORD_PROMPT: &str = "UGFzc3dvcmQ6";

/// The start of an exchange: `AUTH <mechanism> [initial response]`.
pub(crate) fn start(mechanism: u64, initial: &str) -> Answer {
    match mechanism {
        AUTH_PLAIN if initial.is_empty() => Answer::Ask("", Exchange::Plain),
        AUTH_PLAIN => plain(initial.as_bytes()),
        AUTH_LOGIN if initial.is_empty() => Answer::Ask(USERNAME_PROMPT, Exchange::LoginUser),
        AUTH_LOGIN => respond(Exchange::LoginUser, initial.as_bytes()),
        _ => Answer::Refused(Reply::new(504, "5.5.4 mechanism not supported")),
    }
}

/// The client's next line (without CR LF) in an exchange.
pub(crate) fn respond(exchange: Exchange, line: &[u8]) -> Answer {
    if line == b"*" {
        return Answer::Refused(Reply::new(501, "5.0.0 authentication cancelled"));
    }
    match exchange {
        Exchange::Plain => plain(line),
        Exchange::LoginUser => match text(line) {
            Some(user) => Answer::Ask(PASSWORD_PROMPT, Exchange::LoginPassword(user)),
            None => undecodable(),
        },
        Exchange::LoginPassword(user) => match text(line) {
            Some(password) => Answer::Done(Credentials {
                user,
                password: Secret::new(password),
            }),
            None => undecodable(),
        },
    }
}

/// `[authorization name] NUL name NUL password`; acting for someone else is not offered.
fn plain(token: &[u8]) -> Answer {
    let Some(decoded) = decode(token) else {
        return undecodable();
    };
    let mut fields = decoded.split(|&byte| byte == 0);
    let (Some(acting_for), Some(user), Some(password), None) =
        (fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return undecodable();
    };
    let (Ok(user), Ok(password)) = (
        String::from_utf8(user.to_vec()),
        String::from_utf8(password.to_vec()),
    ) else {
        return undecodable();
    };
    if !acting_for.is_empty() && acting_for != user.as_bytes() {
        return Answer::Refused(Reply::new(535, "5.7.8 authentication failed"));
    }
    Answer::Done(Credentials {
        user,
        password: Secret::new(password),
    })
}

/// A base64 line as UTF-8 text.
fn text(line: &[u8]) -> Option<String> {
    String::from_utf8(decode(line)?).ok()
}

/// `=` is the empty response (RFC 4954 section 4).
fn decode(line: &[u8]) -> Option<Vec<u8>> {
    if line == b"=" {
        return Some(Vec::new());
    }
    decode_base64(line)
}

fn undecodable() -> Answer {
    Answer::Refused(Reply::new(501, "5.5.2 cannot decode the response"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn done(user: &str, password: &str) -> Answer {
        Answer::Done(Credentials {
            user: user.to_owned(),
            password: Secret::new(password.to_owned()),
        })
    }

    #[test]
    fn plain_with_and_without_an_initial_response() {
        // "\0user@example.com\0secret"
        let token = "AHVzZXJAZXhhbXBsZS5jb20Ac2VjcmV0";
        assert_eq!(start(AUTH_PLAIN, token), done("user@example.com", "secret"));
        assert_eq!(start(AUTH_PLAIN, ""), Answer::Ask("", Exchange::Plain));
        assert_eq!(
            respond(Exchange::Plain, token.as_bytes()),
            done("user@example.com", "secret")
        );
        // "user@example.com\0user@example.com\0secret": acting for oneself is fine.
        let same = "dXNlckBleGFtcGxlLmNvbQB1c2VyQGV4YW1wbGUuY29tAHNlY3JldA==";
        assert_eq!(start(AUTH_PLAIN, same), done("user@example.com", "secret"));
    }

    #[test]
    fn plain_refuses_acting_for_another_and_odd_tokens() {
        // "other@example.com\0user@example.com\0secret"
        let other = "b3RoZXJAZXhhbXBsZS5jb20AdXNlckBleGFtcGxlLmNvbQBzZWNyZXQ=";
        assert!(matches!(start(AUTH_PLAIN, other), Answer::Refused(reply) if reply.code() == 535));
        for token in ["not base64!", "AHVzZXI=", "AGEAYgBj", "=", "AHVzZXIA/w=="] {
            assert!(
                matches!(start(AUTH_PLAIN, token), Answer::Refused(reply) if reply.code() == 501),
                "{token}"
            );
        }
    }

    #[test]
    fn login_asks_for_the_name_then_the_password() {
        let Answer::Ask(prompt, exchange) = start(AUTH_LOGIN, "") else {
            panic!("ask");
        };
        assert_eq!((prompt, &exchange), (USERNAME_PROMPT, &Exchange::LoginUser));
        // "user@example.com"
        let Answer::Ask(prompt, exchange) = respond(exchange, b"dXNlckBleGFtcGxlLmNvbQ==") else {
            panic!("ask");
        };
        assert_eq!(prompt, PASSWORD_PROMPT);
        assert_eq!(
            respond(exchange, b"c2VjcmV0"),
            done("user@example.com", "secret")
        );
        let initial = start(AUTH_LOGIN, "dXNlckBleGFtcGxlLmNvbQ==");
        assert!(matches!(initial, Answer::Ask(PASSWORD_PROMPT, _)));
    }

    #[test]
    fn a_star_cancels_and_other_mechanisms_are_not_offered() {
        let cancelled = respond(Exchange::LoginUser, b"*");
        assert!(matches!(cancelled, Answer::Refused(reply) if reply.code() == 501));
        let unknown = start(smtp_proto::AUTH_CRAM_MD5, "");
        assert!(matches!(unknown, Answer::Refused(reply) if reply.code() == 504));
    }
}
