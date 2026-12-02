//! The sign-in rules end to end over a real store: setup, password and second factor,
//! sessions and grants, budgets, and the security changes.

#![allow(clippy::expect_used)]

mod support;

use std::sync::{Arc, Mutex};

use mailadmin_auth::PasswordHasher;
use mailadmin_core::Secret;
use mailadmin_store::Store;
use mailadmin_web::sign_in::{
    AuthError, Authenticator, Credentials, FactorAttempt, FactorKind, Need, Setup,
};
use mailadmin_web::{SecretKeys, TotpSecret, issue_setup_token};
use support::base32;

const OWNER: &str = "owner@example.org";
const PASSWORD: &str = "a long dashboard password";
const NOW: i64 = 1_764_000_000;

struct Fixture {
    _directory: tempfile::TempDir,
    auth: Authenticator,
    secret: TotpSecret,
    recovery: Vec<Secret<String>>,
}

fn secret(text: &str) -> Secret<String> {
    Secret::new(text.to_owned())
}

fn code(secret: &TotpSecret, now: i64) -> Secret<String> {
    Secret::new(secret.code(now / 30).expect("code"))
}

fn fixture() -> Fixture {
    let directory = tempfile::tempdir().expect("directory");
    let mut store = Store::open(directory.path()).expect("store");
    let token = issue_setup_token(&mut store, directory.path(), NOW).expect("token");
    let keys = SecretKeys::load(directory.path()).expect("keys");
    let auth = Authenticator::new(
        Arc::new(Mutex::new(store)),
        Arc::new(keys),
        Arc::new(PasswordHasher::new()),
        OWNER,
    );
    let setup = Setup {
        token,
        peer: "192.0.2.1".into(),
    };
    let offer = auth.begin_setup(&setup, NOW).expect("begin");
    let totp = TotpSecret::from_bytes(base32(&offer.secret));
    let recovery = auth
        .finish_setup(&setup, (&secret(PASSWORD), &code(&totp, NOW)), NOW)
        .expect("finish");
    assert!(matches!(
        auth.begin_setup(&setup, NOW),
        Err(AuthError::SetupDenied)
    ));
    Fixture {
        _directory: directory,
        auth,
        secret: totp,
        recovery,
    }
}

fn credentials(password: &str, peer: &str) -> Credentials {
    Credentials {
        email: OWNER.into(),
        password: secret(password),
        peer: peer.into(),
    }
}

fn attempt(challenge: &Secret<String>, kind: FactorKind, code: Secret<String>) -> FactorAttempt {
    FactorAttempt {
        challenge: challenge.clone(),
        kind,
        code,
        peer: "192.0.2.1".into(),
    }
}

/// Signs in at `now` with the TOTP code of that moment.
fn sign_in(fixture: &Fixture, now: i64) -> Result<Secret<String>, AuthError> {
    let challenge = fixture
        .auth
        .login(&credentials(PASSWORD, "192.0.2.1"), now)?;
    let totp = attempt(&challenge, FactorKind::Totp, code(&fixture.secret, now));
    fixture.auth.verify_login(&totp, now)
}

#[test]
fn password_then_totp_opens_a_session_and_a_code_works_once() {
    let fixture = fixture();
    // The setup code's step is used up; the next step signs in.
    let session = sign_in(&fixture, NOW + 30).expect("signed in");
    assert!(
        fixture
            .auth
            .session(&session, Need::Session, NOW + 31)
            .is_ok()
    );
    assert_eq!(
        sign_in(&fixture, NOW + 30).map(drop),
        Err(AuthError::Failed)
    );
    assert_eq!(
        fixture.auth.session(&secret("forged"), Need::Session, NOW),
        Err(AuthError::Required)
    );
}

#[test]
fn wrong_password_address_or_weak_password_fails() {
    let fixture = fixture();
    let wrong = credentials("another long password!", "192.0.2.1");
    assert_eq!(
        fixture.auth.login(&wrong, NOW).map(drop),
        Err(AuthError::Failed)
    );
    let mut stranger = credentials(PASSWORD, "192.0.2.1");
    stranger.email = "someone@example.org".into();
    assert_eq!(
        fixture.auth.login(&stranger, NOW).map(drop),
        Err(AuthError::Failed)
    );
    let short = credentials("short", "192.0.2.1");
    assert_eq!(
        fixture.auth.login(&short, NOW).map(drop),
        Err(AuthError::InvalidPassword)
    );
}

#[test]
fn a_recovery_code_signs_in_once_and_email_codes_are_not_offered_yet() {
    let fixture = fixture();
    let first = fixture.recovery.first().expect("code").clone();
    let challenge = fixture
        .auth
        .login(&credentials(PASSWORD, "p"), NOW)
        .expect("login");
    let recovery = attempt(&challenge, FactorKind::Recovery, first.clone());
    assert!(fixture.auth.verify_login(&recovery, NOW).is_ok());
    let again = fixture
        .auth
        .login(&credentials(PASSWORD, "p"), NOW)
        .expect("login");
    let reused = attempt(&again, FactorKind::Recovery, first);
    assert_eq!(
        fixture.auth.verify_login(&reused, NOW).map(drop),
        Err(AuthError::Failed)
    );
    let email = attempt(&again, FactorKind::Email, secret("123456"));
    assert_eq!(
        fixture.auth.verify_login(&email, NOW).map(drop),
        Err(AuthError::EmailUnavailable)
    );
    assert!(!fixture.auth.email_available());
}

#[test]
fn challenges_expire_and_serve_only_their_purpose() {
    let fixture = fixture();
    let challenge = fixture
        .auth
        .login(&credentials(PASSWORD, "p"), NOW)
        .expect("login");
    let late = NOW + 300;
    let totp = attempt(&challenge, FactorKind::Totp, code(&fixture.secret, late));
    assert_eq!(
        fixture.auth.verify_login(&totp, late).map(drop),
        Err(AuthError::Failed)
    );
    let session = sign_in(&fixture, NOW + 60).expect("signed in");
    let login_challenge = fixture
        .auth
        .login(&credentials(PASSWORD, "p"), NOW + 60)
        .expect("login");
    let as_reauth = attempt(
        &login_challenge,
        FactorKind::Totp,
        code(&fixture.secret, NOW + 90),
    );
    assert_eq!(
        fixture.auth.verify_reauth(&as_reauth, &session, NOW + 90),
        Err(AuthError::Failed)
    );
}

#[test]
fn grants_confirm_for_operations_and_reauth_for_settings_for_five_minutes() {
    let fixture = fixture();
    let session = sign_in(&fixture, NOW + 30).expect("signed in");
    let check = |need, now| fixture.auth.session(&session, need, now);
    assert_eq!(
        check(Need::Confirmed, NOW + 31),
        Err(AuthError::ConfirmationRequired)
    );
    assert_eq!(
        check(Need::Recent, NOW + 31),
        Err(AuthError::RecentRequired)
    );

    let owner = credentials(PASSWORD, "p");
    fixture
        .auth
        .confirm(&owner, &session, NOW + 40)
        .expect("confirm");
    assert!(check(Need::Confirmed, NOW + 41).is_ok());
    assert_eq!(
        check(Need::Recent, NOW + 41),
        Err(AuthError::RecentRequired)
    );
    assert_eq!(
        check(Need::Confirmed, NOW + 340),
        Err(AuthError::ConfirmationRequired)
    );

    let challenge = fixture
        .auth
        .reauth(&owner, &session, NOW + 360)
        .expect("reauth");
    let totp = attempt(
        &challenge,
        FactorKind::Totp,
        code(&fixture.secret, NOW + 360),
    );
    fixture
        .auth
        .verify_reauth(&totp, &session, NOW + 360)
        .expect("verified");
    assert!(check(Need::Recent, NOW + 361).is_ok());
    assert!(check(Need::Confirmed, NOW + 361).is_ok());
    assert_eq!(
        check(Need::Recent, NOW + 660),
        Err(AuthError::RecentRequired)
    );
}

#[test]
fn sessions_end_when_idle_or_old_or_signed_out() {
    let fixture = fixture();
    let session = sign_in(&fixture, NOW + 30).expect("signed in");
    let check = |now| fixture.auth.session(&session, Need::Session, now);
    // Activity keeps it alive in steps under 15 minutes, up to 12 hours.
    let mut now = NOW + 30;
    while now + 800 < NOW + 30 + 43_200 {
        now += 800;
        assert!(check(now).is_ok(), "{now}");
    }
    assert_eq!(check(NOW + 30 + 43_200), Err(AuthError::Required));

    let idle = sign_in(&fixture, NOW + 60).expect("signed in");
    assert_eq!(
        fixture.auth.session(&idle, Need::Session, NOW + 60 + 900),
        Err(AuthError::Required)
    );
    let out = sign_in(&fixture, NOW + 90).expect("signed in");
    fixture.auth.logout(&out, NOW + 91).expect("logout");
    assert_eq!(
        fixture.auth.session(&out, Need::Session, NOW + 92),
        Err(AuthError::Required)
    );
}

#[test]
fn one_client_gets_15_attempts_in_15_minutes() {
    let fixture = fixture();
    let wrong = credentials("another long password!", "198.51.100.9");
    // Setup took two attempts from another client.
    for _ in 0..15 {
        assert_eq!(
            fixture.auth.login(&wrong, NOW).map(drop),
            Err(AuthError::Failed)
        );
    }
    let limited = fixture
        .auth
        .login(&credentials(PASSWORD, "198.51.100.9"), NOW);
    assert_eq!(limited.map(drop), Err(AuthError::RateLimited(900)));
    assert!(
        fixture
            .auth
            .login(&credentials(PASSWORD, "192.0.2.50"), NOW)
            .is_ok()
    );
}

#[test]
fn a_new_password_needs_reauth_and_ends_every_session() {
    let fixture = fixture();
    let session = sign_in(&fixture, NOW + 30).expect("signed in");
    let other = sign_in(&fixture, NOW + 60).expect("signed in");
    let new = secret("a brand new dashboard password");
    assert_eq!(
        fixture.auth.change_password(&session, &new, NOW + 61),
        Err(AuthError::RecentRequired)
    );
    let owner = credentials(PASSWORD, "p");
    let challenge = fixture
        .auth
        .reauth(&owner, &session, NOW + 90)
        .expect("reauth");
    let totp = attempt(
        &challenge,
        FactorKind::Totp,
        code(&fixture.secret, NOW + 90),
    );
    fixture
        .auth
        .verify_reauth(&totp, &session, NOW + 90)
        .expect("verified");
    assert_eq!(
        fixture
            .auth
            .change_password(&session, &secret("short"), NOW + 91),
        Err(AuthError::InvalidPassword)
    );
    fixture
        .auth
        .change_password(&session, &new, NOW + 91)
        .expect("changed");
    for ended in [&session, &other] {
        assert_eq!(
            fixture.auth.session(ended, Need::Session, NOW + 92),
            Err(AuthError::Required)
        );
    }
    assert_eq!(
        fixture.auth.login(&owner, NOW + 92).map(drop),
        Err(AuthError::Failed)
    );
    let renewed = credentials("a brand new dashboard password", "p");
    assert!(fixture.auth.login(&renewed, NOW + 92).is_ok());
}

#[test]
fn a_new_totp_secret_is_proved_by_its_own_session_and_brings_new_recovery_codes() {
    let fixture = fixture();
    let session = sign_in(&fixture, NOW + 30).expect("signed in");
    let other = sign_in(&fixture, NOW + 60).expect("signed in");
    let owner = credentials(PASSWORD, "p");
    for (current, now) in [(&session, NOW + 90), (&other, NOW + 120)] {
        let challenge = fixture.auth.reauth(&owner, current, now).expect("reauth");
        let totp = attempt(&challenge, FactorKind::Totp, code(&fixture.secret, now));
        fixture
            .auth
            .verify_reauth(&totp, current, now)
            .expect("verified");
    }
    let offer = fixture.auth.begin_totp(&session, NOW + 121).expect("offer");
    let replacement = TotpSecret::from_bytes(base32(&offer.secret));
    let proof = code(&replacement, NOW + 150);
    assert_eq!(
        fixture
            .auth
            .confirm_totp(&other, (&proof, "p"), NOW + 150)
            .map(drop),
        Err(AuthError::ReplacementExpired)
    );
    let wrong = code(&fixture.secret, NOW + 150);
    assert_eq!(
        fixture
            .auth
            .confirm_totp(&session, (&wrong, "p"), NOW + 150)
            .map(drop),
        Err(AuthError::Failed)
    );
    let codes = fixture
        .auth
        .confirm_totp(&session, (&proof, "p"), NOW + 150)
        .expect("replaced");
    assert_eq!(codes.len(), 5);
    assert_eq!(
        fixture.auth.session(&session, Need::Session, NOW + 151),
        Err(AuthError::Required)
    );
    // The old secret and old recovery codes no longer sign in; the new secret does.
    let challenge = fixture.auth.login(&owner, NOW + 180).expect("login");
    let old = attempt(
        &challenge,
        FactorKind::Totp,
        code(&fixture.secret, NOW + 180),
    );
    assert_eq!(
        fixture.auth.verify_login(&old, NOW + 180).map(drop),
        Err(AuthError::Failed)
    );
    let old_recovery = fixture.recovery.first().expect("code").clone();
    let recovery = attempt(&challenge, FactorKind::Recovery, old_recovery);
    assert_eq!(
        fixture.auth.verify_login(&recovery, NOW + 180).map(drop),
        Err(AuthError::Failed)
    );
    let new = attempt(&challenge, FactorKind::Totp, code(&replacement, NOW + 180));
    assert!(fixture.auth.verify_login(&new, NOW + 180).is_ok());
}

#[test]
fn the_csrf_token_belongs_to_its_session() {
    let fixture = fixture();
    let session = sign_in(&fixture, NOW + 30).expect("signed in");
    let other = sign_in(&fixture, NOW + 60).expect("signed in");
    let token = fixture.auth.csrf_token(&session);
    assert!(fixture.auth.csrf_matches(&session, &token));
    assert!(!fixture.auth.csrf_matches(&other, &token));
    assert!(!fixture.auth.csrf_matches(&session, ""));
    assert_ne!(token, *session.expose());
}

// Regression tests from the 2026-12-03 sign-in break-test.

#[test]
fn racing_answers_to_one_challenge_open_one_session() {
    let fixture = fixture();
    // Five rounds of four attempts stay under the total budget of 30 (setup used two).
    for round in 0..5_i64 {
        let now = NOW + 30 * (3 * round + 2);
        let owner = credentials(PASSWORD, &format!("198.51.100.{round}"));
        let challenge = fixture.auth.login(&owner, now).expect("login");
        let barrier = std::sync::Barrier::new(3);
        let opened = std::thread::scope(|scope| {
            let threads: Vec<_> = [-30, 0, 30]
                .into_iter()
                .map(|offset| {
                    let (auth, barrier) = (&fixture.auth, &barrier);
                    let code = code(&fixture.secret, now + offset);
                    let challenge = challenge.clone();
                    scope.spawn(move || {
                        let mut totp = attempt(&challenge, FactorKind::Totp, code);
                        totp.peer = format!("203.0.113.{}", round * 3 + offset / 30 + 1);
                        barrier.wait();
                        auth.verify_login(&totp, now).is_ok()
                    })
                })
                .collect();
            threads
                .into_iter()
                .map(|thread| thread.join().expect("thread"))
                .filter(|opened| *opened)
                .count()
        });
        assert_eq!(opened, 1, "round {round}");
    }
}

#[test]
fn extreme_times_are_refused_without_panicking() {
    let fixture = fixture();
    for now in [i64::MIN, i64::MAX] {
        let _ = fixture.auth.login(&credentials(PASSWORD, "edge"), now);
        let _ = fixture.auth.session(&secret("none"), Need::Session, now);
    }
    // The store is still usable: no lock was poisoned.
    assert!(sign_in(&fixture, NOW + 30).is_ok());
}

#[test]
fn a_closed_setup_refuses_before_hashing() {
    let fixture = fixture();
    let setup = Setup {
        token: secret("0".repeat(64).as_str()),
        peer: "192.0.2.99".into(),
    };
    let started = std::time::Instant::now();
    let refused = fixture
        .auth
        .finish_setup(&setup, (&secret(PASSWORD), &secret("123456")), NOW);
    assert_eq!(refused.map(drop), Err(AuthError::SetupDenied));
    // An Argon2id hash takes tens of milliseconds; the refusal comes first.
    assert!(
        started.elapsed() < std::time::Duration::from_millis(20),
        "{:?}",
        started.elapsed()
    );
}
