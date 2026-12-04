//! `/api/telemetry` and `/api/diagnostics` (00-INVENTORY 1.5, 8.1): the old shapes and field
//! names, computed in the process. A part that cannot be read says `unknown` with a reason;
//! these routes never fail for it (00-INVENTORY 13.15).

use mailadmin_store::{Store, StoreError};
use serde_json::{Map, Value, json};

use super::checks::{INODE_FREE_MINIMUM, RECOVERY_POINT_SECONDS, disk_free_minimum};
use super::{Monitor, lock};

/// The age past which the last monitor round is stale (00-INVENTORY 8.1).
const MONITORING_STALE_SECONDS: i64 = 600;

impl Monitor {
    /// The host summary at `now` (Unix seconds).
    #[must_use]
    pub fn summary(&self, now: i64) -> Value {
        #[allow(clippy::cast_precision_loss)] // Unix seconds are far below 2^52.
        let mut fields = self.0.host.numbers(now as f64);
        fields.insert("observed_at".into(), json!(now));
        fields.insert("scope".into(), json!("host"));
        fields.insert("thresholds".into(), self.thresholds());
        fields.insert("certificates".into(), self.certificates(now));
        fields.insert("monitoring".into(), self.monitoring(now));
        // The Google verifier was dropped (D-204); Google's own checks keep running.
        fields.insert("external_monitoring".into(), unknown("not_configured"));
        fields.insert("backup".into(), self.backup());
        Value::Object(fields)
    }

    /// The Server and Overview pages' diagnostics at `now`.
    #[must_use]
    pub fn diagnostics(&self, now: i64) -> Value {
        // The host numbers first: `/proc` and `statvfs` need no store.
        let summary = self.summary(now);
        let store = lock(&self.0.store);
        let sender = self.0.relay.code_sender();
        json!({
            "host": {
                "protocol": 1,
                "summary": summary,
                "maddy": inventory(&store, now).unwrap_or_else(|_| unknown_at("store_unavailable", now)),
                "unresolved": [],
            },
            "dns_mx": dns_mx(&store).unwrap_or_else(|_| unobserved()),
            "relay": { "state": relay_state(&store, sender).unwrap_or("not_configured") },
            "capabilities": {
                "permanent_deletion": false,
                "email_otp": store.email_codes_enabled().unwrap_or(false),
            },
        })
    }

    fn thresholds(&self) -> Value {
        match self.0.host.disk() {
            Some(disk) => json!({
                "disk_free_minimum_bytes": disk_free_minimum(disk),
                "inode_free_minimum": INODE_FREE_MINIMUM,
                "recovery_point_seconds": RECOVERY_POINT_SECONDS,
            }),
            None => json!({ "state": "unavailable" }),
        }
    }

    /// The certificate served on IMAP (`maddy`, the old name) and HTTPS (`mail-admin`).
    fn certificates(&self, now: i64) -> Value {
        let Some(expiry) = self.0.tls.expiry() else {
            return unknown("unavailable");
        };
        let served = json!({ "state": "served", "served_expiry": expiry });
        json!({
            "observed_at": now,
            "expiry": expiry,
            "consumers": { "maddy": served, "mail-admin": served },
        })
    }

    /// The newest backup, in the old observation's names.
    fn backup(&self) -> Value {
        if !self.0.backups {
            return unknown("not_configured");
        }
        let status = lock(&self.0.store).backup_status();
        let Ok((snapshot, run)) = status else {
            return unknown("unavailable");
        };
        let available = run.as_ref().is_some_and(|run| run.state == "complete");
        let checked = run.as_ref().map(|run| run.updated);
        match snapshot {
            Some(row) => json!({
                "observed_at": row.observed, "cutoff": iso_utc(row.cutoff),
                "verified": row.verified, "available": available,
                "restore_passed": row.verified, "availability_observed_at": checked,
            }),
            None => json!({ "state": "unknown", "reason": "no_backup_yet",
                            "available": available, "availability_observed_at": checked }),
        }
    }

    fn monitoring(&self, now: i64) -> Value {
        match *lock(&self.0.last_round) {
            None => unknown("unavailable"),
            Some((at, outcome)) if now - at > MONITORING_STALE_SECONDS => {
                json!({ "state": "stale", "reason": "stale", "outcome": outcome, "observed_at": at })
            }
            Some((at, outcome)) => json!({ "outcome": outcome, "observed_at": at }),
        }
    }
}

/// The native mail store's answer, in the old Maddy block's names.
fn inventory(store: &Store, now: i64) -> Result<Value, StoreError> {
    let mailboxes = store.mailboxes()?;
    let with_password = mailboxes
        .iter()
        .filter(|mailbox| mailbox.has_password)
        .count();
    Ok(json!({
        "state": "available",
        "observed_at": now,
        "credential_count": with_password,
        "storage_count": mailboxes.len(),
    }))
}

/// The primary domain's MX as the last domain check saw it (no lookup per request).
fn dns_mx(store: &Store) -> Result<Value, StoreError> {
    let Some(primary) = store.domains()?.into_iter().find(|domain| domain.primary) else {
        return Ok(unobserved());
    };
    let checks: Option<Value> = primary
        .last_checks
        .as_deref()
        .and_then(|text| serde_json::from_str(text).ok());
    let mx_ok = checks
        .as_ref()
        .and_then(|checks| checks.pointer("/checks/mx/state"))
        .and_then(Value::as_str)
        == Some("ok");
    let mut fields = Map::new();
    fields.insert("observed_at".into(), json!(primary.checked_at));
    fields.insert("configured_mode".into(), json!("direct"));
    fields.insert(
        "state".into(),
        json!(if mx_ok { "verified" } else { "unknown" }),
    );
    if !mx_ok {
        fields.insert("reason".into(), json!("dns_observation_unavailable"));
    }
    Ok(Value::Object(fields))
}

fn unobserved() -> Value {
    json!({ "configured_mode": "direct", "state": "unknown", "reason": "dns_observation_unavailable" })
}

/// `delivery_confirmed`, `configured_unverified` or `not_configured`.
fn relay_state(store: &Store, sender: &str) -> Result<&'static str, StoreError> {
    let Some(saved) = store.relay()? else {
        return Ok("not_configured");
    };
    Ok(if store.sender_confirmed(sender, saved.revision)? {
        "delivery_confirmed"
    } else {
        "configured_unverified"
    })
}

/// `2026-12-03T21:00:00Z`, which the UI parses as a date.
fn iso_utc(unix: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp(unix).map_or_else(
        |_| unix.to_string(),
        |moment| {
            format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
                moment.year(),
                u8::from(moment.month()),
                moment.day(),
                moment.hour(),
                moment.minute(),
                moment.second()
            )
        },
    )
}

fn unknown(reason: &str) -> Value {
    json!({ "state": "unknown", "reason": reason })
}

fn unknown_at(reason: &str, now: i64) -> Value {
    json!({ "state": "unknown", "reason": reason, "observed_at": now })
}
