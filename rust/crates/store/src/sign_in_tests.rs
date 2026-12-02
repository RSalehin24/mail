//! Sign-in state: single-use factors, sessions, invalidation and rate budgets.

use mailadmin_core::Secret;

use crate::tests::{NOW, fixture};
use crate::{
    Answer, BudgetLimits, Challenge, ChallengePurpose, Expiring, Factor, RecentSession,
    Reservation, Session, Store, TotpReplacement,
};

fn challenge(digest: &str, purpose: ChallengePurpose, session: Option<&str>) -> Challenge {
    Challenge {
        digest: digest.to_owned(),
        purpose,
        session: session.map(str::to_owned),
        revision: 0,
        created: NOW,
        expires: NOW + 300,
    }
}

fn session(digest: &str) -> Session {
    Session {
        digest: digest.to_owned(),
        revision: 0,
        created: NOW,
        last_activity: NOW,
        expires: NOW + 43_200,
        recent_auth: None,
    }
}

fn sign_in(store: &mut Store, challenge_digest: &str, factor: &Factor, cookie: &str) -> bool {
    let login = Challenge {
        revision: store.admin().expect("admin").revision,
        ..challenge(challenge_digest, ChallengePurpose::Login, None)
    };
    store.add_challenge(&login).expect("challenge");
    let new = session(cookie);
    store
        .answer_challenge(&Answer {
            challenge: &login,
            factor,
            new_session: Some(&new),
            now: NOW,
        })
        .expect("answer")
}

/// Signs in as `cookie` (TOTP step `step`) and re-authenticates (step + 1) at `NOW`.
fn recent_session(store: &mut Store, cookie: &str, step: i64) {
    assert!(sign_in(
        store,
        &format!("{cookie}-login"),
        &Factor::TotpStep(step),
        cookie
    ));
    let reauth = challenge(
        &format!("{cookie}-reauth"),
        ChallengePurpose::Reauth,
        Some(cookie),
    );
    store.add_challenge(&reauth).expect("challenge");
    let answer = Answer {
        challenge: &reauth,
        factor: &Factor::TotpStep(step + 1),
        new_session: None,
        now: NOW,
    };
    assert!(store.answer_challenge(&answer).expect("answer"));
}

fn authority(cookie: &str) -> RecentSession<'_> {
    RecentSession {
        digest: cookie,
        since: NOW - 300,
    }
}

/// New recovery codes, made from a recent session (steps 1 and 2); every session ends.
fn with_recovery_codes(store: &mut Store, codes: &[&str]) {
    recent_session(store, "setup", 1);
    let codes: Vec<String> = codes.iter().map(|code| (*code).to_owned()).collect();
    assert!(
        store
            .renew_recovery_codes(&codes, &authority("setup"), NOW)
            .expect("codes")
    );
}

#[test]
fn a_totp_step_opens_one_session_and_cannot_be_used_twice() {
    let mut store = fixture().store;
    assert!(sign_in(&mut store, "c1", &Factor::TotpStep(10), "s1"));
    assert!(store.challenge("c1").expect("read").is_none());
    assert_eq!(store.session("s1").expect("read"), Some(session("s1")));
    // The same and older steps are replays.
    assert!(!sign_in(&mut store, "c2", &Factor::TotpStep(10), "s2"));
    assert!(!sign_in(&mut store, "c3", &Factor::TotpStep(9), "s3"));
    assert!(store.session("s2").expect("read").is_none());
    // A refused answer leaves the challenge for another try.
    assert!(store.challenge("c2").expect("read").is_some());
    assert!(sign_in(&mut store, "c4", &Factor::TotpStep(11), "s4"));
}

#[test]
fn a_recovery_code_works_once() {
    let mut store = fixture().store;
    with_recovery_codes(&mut store, &["r1", "r2"]);
    assert!(sign_in(
        &mut store,
        "c1",
        &Factor::Recovery("r1".into()),
        "s1"
    ));
    assert!(!sign_in(
        &mut store,
        "c2",
        &Factor::Recovery("r1".into()),
        "s2"
    ));
    assert!(!sign_in(
        &mut store,
        "c3",
        &Factor::Recovery("nope".into()),
        "s3"
    ));
    assert_eq!(store.unused_recovery_codes().expect("codes"), ["r2"]);
}

#[test]
fn re_authentication_marks_its_own_session_recent() {
    let mut store = fixture().store;
    assert!(sign_in(&mut store, "c1", &Factor::TotpStep(1), "s1"));
    let reauth = challenge("c2", ChallengePurpose::Reauth, Some("s1"));
    store.add_challenge(&reauth).expect("challenge");
    let answer = Answer {
        challenge: &reauth,
        factor: &Factor::TotpStep(2),
        new_session: None,
        now: NOW + 60,
    };
    assert!(store.answer_challenge(&answer).expect("answer"));
    let current = store.session("s1").expect("read").expect("session");
    assert_eq!(current.recent_auth, Some(NOW + 60));
}

#[test]
fn confirmations_belong_to_one_session_revision_and_time() {
    let mut store = fixture().store;
    let mut grant = challenge("g1", ChallengePurpose::Confirmation, Some("s1"));
    store.add_challenge(&grant).expect("grant");
    assert!(store.confirmed("s1", 0, NOW).expect("read"));
    assert!(!store.confirmed("s2", 0, NOW).expect("read"));
    assert!(!store.confirmed("s1", 1, NOW).expect("read"));
    assert!(!store.confirmed("s1", 0, NOW + 300).expect("read"));
    grant.digest = "g2".into();
    store.add_challenge(&grant).expect("second grant");
    store.end_session("s1", NOW).expect("logout");
    assert!(!store.confirmed("s1", 0, NOW).expect("read"));
}

#[test]
fn a_password_change_ends_every_session_and_raises_the_revision() {
    let mut store = fixture().store;
    recent_session(&mut store, "s1", 1);
    let pending = challenge("c2", ChallengePurpose::Login, None);
    store.add_challenge(&pending).expect("challenge");
    let before = store.admin().expect("admin").revision;
    // Not from a recent session: nothing changes.
    let stale = RecentSession {
        digest: "s1",
        since: NOW,
    };
    assert!(
        !store
            .change_admin_password("x", &stale, NOW)
            .expect("refused")
    );
    assert!(
        !store
            .change_admin_password("x", &authority("gone"), NOW)
            .expect("refused")
    );
    assert!(
        store
            .change_admin_password("new hash", &authority("s1"), NOW)
            .expect("change")
    );
    let admin = store.admin().expect("admin");
    assert_eq!(admin.revision, before + 1);
    assert_eq!(admin.password_hash.expose(), "new hash");
    assert!(store.session("s1").expect("read").is_none());
    assert!(store.challenge("c2").expect("read").is_none());
}

#[test]
fn a_totp_replacement_needs_its_session_its_offer_time_and_a_new_step() {
    let mut store = fixture().store;
    recent_session(&mut store, "s1", 5);
    let offer = Expiring {
        value: Secret::new("sealed offer".to_owned()),
        expires: NOW + 600,
    };
    store.offer_totp(&offer, "s1").expect("offer");
    assert_eq!(
        store.offered_totp().expect("read"),
        Some((offer, "s1".to_owned()))
    );
    let mut replacement = TotpReplacement {
        sealed_secret: "sealed".into(),
        offered: "sealed offer".into(),
        step: 7,
        session: "s2".into(),
        recent_since: NOW - 300,
        recovery_verifiers: vec!["r9".into()],
        now: NOW,
    };
    assert!(!store.replace_totp(&replacement).expect("other session"));
    replacement.session = "s1".into();
    replacement.step = 6;
    assert!(!store.replace_totp(&replacement).expect("old step"));
    replacement.step = 7;
    replacement.offered = "an older offer".into();
    assert!(!store.replace_totp(&replacement).expect("replaced offer"));
    replacement.offered = "sealed offer".into();
    replacement.now = NOW + 600;
    assert!(!store.replace_totp(&replacement).expect("expired"));
    replacement.now = NOW;
    replacement.recent_since = NOW;
    assert!(!store.replace_totp(&replacement).expect("not recent"));
    replacement.recent_since = NOW - 300;
    assert!(store.replace_totp(&replacement).expect("replace"));
    let admin = store.admin().expect("admin");
    assert_eq!(
        (admin.totp_secret.expose().as_str(), admin.last_step),
        ("sealed", 7)
    );
    assert_eq!(store.unused_recovery_codes().expect("codes"), ["r9"]);
    assert!(store.session("s1").expect("read").is_none());
    assert_eq!(store.offered_totp().expect("read"), None);
}

#[test]
fn budgets_hold_per_client_and_in_total_and_say_how_long_to_wait() {
    let mut store = fixture().store;
    let limits = BudgetLimits {
        total: 3,
        per_peer: 2,
        window: 900,
    };
    let reserve = |store: &mut Store, peer: &str, now: i64| {
        let reservation = Reservation {
            bucket: "auth",
            peer,
            limits,
            now,
        };
        store.reserve(&reservation).expect("reserve")
    };
    assert_eq!(reserve(&mut store, "a", NOW), None);
    assert_eq!(reserve(&mut store, "a", NOW + 10), None);
    assert_eq!(reserve(&mut store, "a", NOW + 20), Some(880));
    assert_eq!(reserve(&mut store, "b", NOW + 20), None);
    assert_eq!(reserve(&mut store, "c", NOW + 30), Some(870));
    // The window rolls: the oldest reservation leaves after 900 s.
    assert_eq!(reserve(&mut store, "c", NOW + 901), None);
    assert_eq!(reserve(&mut store, "a", NOW + 901), Some(9));
}

#[test]
fn pruning_drops_only_what_has_expired() {
    let mut store = fixture().store;
    assert!(sign_in(&mut store, "c1", &Factor::TotpStep(1), "s1"));
    store
        .add_challenge(&challenge("c2", ChallengePurpose::Login, None))
        .expect("challenge");
    store.prune_sign_in(NOW + 299).expect("prune");
    assert!(store.challenge("c2").expect("read").is_some());
    store.prune_sign_in(NOW + 300).expect("prune");
    assert!(store.challenge("c2").expect("read").is_none());
    assert!(store.session("s1").expect("read").is_some());
    store.prune_sign_in(NOW + 43_200).expect("prune");
    assert!(store.session("s1").expect("read").is_none());
}

// Regression tests from the 2026-12-03 sign-in break-test.

#[test]
fn a_challenge_is_answered_at_most_once() {
    let mut store = fixture().store;
    with_recovery_codes(&mut store, &["r1", "r2"]);
    let login = Challenge {
        revision: store.admin().expect("admin").revision,
        ..challenge("c1", ChallengePurpose::Login, None)
    };
    store.add_challenge(&login).expect("challenge");
    for (code, cookie, expected) in [("r1", "s1", true), ("r2", "s2", false)] {
        let new = session(cookie);
        let answer = Answer {
            challenge: &login,
            factor: &Factor::Recovery(code.into()),
            new_session: Some(&new),
            now: NOW,
        };
        assert_eq!(store.answer_challenge(&answer).expect("answer"), expected);
    }
    assert!(store.session("s2").expect("read").is_none());
    // The refused second answer consumed nothing.
    assert_eq!(store.unused_recovery_codes().expect("codes"), ["r2"]);
}

#[test]
fn a_voided_or_expired_challenge_consumes_no_factor() {
    let mut store = fixture().store;
    with_recovery_codes(&mut store, &["r1"]);
    // The revision moved when the codes were renewed, so revision 0 challenges are void.
    let revision = store.admin().expect("admin").revision;
    let login = challenge("c1", ChallengePurpose::Login, None);
    store.add_challenge(&login).expect("challenge");
    let current = Challenge {
        digest: "c2".into(),
        revision,
        ..login.clone()
    };
    store.add_challenge(&current).expect("challenge");
    let new = session("s1");
    let factor = Factor::Recovery("r1".into());
    let answer = |challenge, now| Answer {
        challenge,
        factor: &factor,
        new_session: Some(&new),
        now,
    };
    assert!(!store.answer_challenge(&answer(&login, NOW)).expect("void"));
    assert!(
        !store
            .answer_challenge(&answer(&current, NOW + 300))
            .expect("expired")
    );
    assert_eq!(store.unused_recovery_codes().expect("codes"), ["r1"]);
    assert!(
        store
            .answer_challenge(&answer(&current, NOW))
            .expect("valid")
    );
}

#[test]
fn extreme_times_do_not_overflow_the_budget() {
    let mut store = fixture().store;
    let limits = BudgetLimits {
        total: 1,
        per_peer: 1,
        window: 900,
    };
    for now in [i64::MIN, i64::MAX, i64::MAX] {
        let reservation = Reservation {
            bucket: "auth",
            peer: "a",
            limits,
            now,
        };
        store.reserve(&reservation).expect("no panic");
    }
}
