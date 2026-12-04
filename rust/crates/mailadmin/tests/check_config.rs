//! `mailadmin check-config`: a good configuration passes, and each problem it is there to catch
//! stops it with a message that names the problem (and never a secret).

#![allow(clippy::expect_used)]

#[path = "../../net/tests/certificates/mod.rs"]
mod certificates;
mod support;

use std::path::Path;
use std::process::{Command, Output};

use support::{PROGRAM, config};

fn check(config: &Path, secrets: Option<&Path>) -> Output {
    let mut command = Command::new(PROGRAM);
    command.args(["check-config", "--config"]).arg(config);
    if let Some(secrets) = secrets {
        command.arg("--secrets").arg(secrets);
    }
    command.output().expect("run")
}

/// The test configuration with a certificate valid for `days` and the dashboard on.
fn with_tls(directory: &Path, days: u32) -> std::path::PathBuf {
    certificates::certificate_for_days(directory, ("mail.rsalehin24.me", days));
    let path = config(directory);
    let mut text = std::fs::read_to_string(&path).expect("config");
    text.push_str(&format!(
        "[tls]\ncertificate = \"{}\"\nkey = \"{}\"\n[web]\nlisten = \"127.0.0.1:0\"\nowner = \"owner@example.org\"\n",
        directory.join("chain.pem").display(),
        directory.join("key.pem").display()
    ));
    std::fs::write(&path, text).expect("config");
    std::fs::create_dir_all(directory.join("data")).expect("data directory");
    path
}

fn bootstrap(directory: &Path) {
    let done = Command::new(PROGRAM)
        .arg("bootstrap")
        .arg(directory.join("data"))
        .output()
        .expect("bootstrap");
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
}

#[test]
fn a_good_configuration_passes_and_says_what_it_checked() {
    let directory = tempfile::tempdir().expect("directory");
    let path = with_tls(directory.path(), 90);
    bootstrap(directory.path());
    let output = check(&path, None);
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        report.contains("certificate and key match, 89 days left")
            || report.contains("90 days left"),
        "{report}"
    );
    assert!(report.contains("ok: data directory"), "{report}");
}

#[test]
fn an_unknown_key_a_short_certificate_and_missing_keys_are_refused() {
    let directory = tempfile::tempdir().expect("directory");
    let path = with_tls(directory.path(), 90);
    let output = check(&path, None);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("mailadmin bootstrap"));

    bootstrap(directory.path());
    let mut text = std::fs::read_to_string(&path).expect("config");
    text.push_str("[surprise]\nkey = 1\n");
    let unknown = directory.path().join("unknown.toml");
    std::fs::write(&unknown, text).expect("config");
    let output = check(&unknown, None);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("surprise"));

    let short = tempfile::tempdir().expect("directory");
    let path = with_tls(short.path(), 3);
    bootstrap(short.path());
    let output = check(&path, None);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("expires in"));
}

#[test]
fn a_part_without_its_secret_is_refused_without_printing_secrets() {
    let directory = tempfile::tempdir().expect("directory");
    let path = config(directory.path());
    let mut text = std::fs::read_to_string(&path).expect("config");
    text.push_str("[dns_update]\nzone_id = \"0123456789abcdef0123456789abcdef\"\n");
    std::fs::write(&path, text).expect("config");
    let secrets = directory.path().join("secrets.toml");
    std::fs::write(&secrets, "backup_password = \"a secret value 42\"\n").expect("secrets");
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&secrets, std::fs::Permissions::from_mode(0o600)).expect("mode");
    let output = check(&path, Some(&secrets));
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.status.success(), "{all}");
    assert!(all.contains("cloudflare_dns_token"), "{all}");
    assert!(!all.contains("a secret value 42"));
}
