//! Throwaway self-signed certificates; no private key is kept in the repository.

use std::path::Path;
use std::process::Command;

pub struct Certificate {
    pub chain: Vec<u8>,
    pub key: Vec<u8>,
}

/// A throwaway self-signed certificate; no private key is kept in the repository.
pub fn certificate(directory: &Path, name: &str) -> Certificate {
    certificate_for_days(directory, (name, 1))
}

/// The same, valid for `days` (the UI fixture shows a healthy expiry).
pub fn certificate_for_days(directory: &Path, (name, days): (&str, u32)) -> Certificate {
    let (chain, key) = (directory.join("chain.pem"), directory.join("key.pem"));
    let status = Command::new("/usr/bin/openssl")
        .args([
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-nodes",
            "-days",
            &days.to_string(),
        ])
        .args(["-pkeyopt", "ec_paramgen_curve:prime256v1"])
        .args(["-subj", &format!("/CN={name}")])
        .args(["-addext", &format!("subjectAltName=DNS:{name}")])
        .args(["-addext", "basicConstraints=critical,CA:FALSE"])
        .arg("-keyout")
        .arg(&key)
        .arg("-out")
        .arg(&chain)
        .stderr(std::process::Stdio::null())
        .status()
        .expect("run openssl");
    assert!(status.success());
    Certificate {
        chain: std::fs::read(chain).expect("chain"),
        key: std::fs::read(key).expect("key"),
    }
}
