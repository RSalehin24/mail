//! The outbound queue's records and what an interrupted run leaves of them.

use std::fs;

use crate::tests::{NOW, address, fixture};
use crate::{NewOutbound, OutboundId, StoreError};

const MESSAGE: &[u8] = b"From: mail@rsalehin24.me\r\nSubject: out\r\n\r\nbody\r\n";

fn queue_files(directory: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(directory.join("queue"))
        .expect("queue directory")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

#[test]
fn each_recipient_gets_a_row_and_all_share_one_file() {
    let mut fixture = fixture();
    let sender = address("mail@rsalehin24.me");
    let recipients = [address("a@example.com"), address("b@example.org")];
    let message = NewOutbound {
        bytes: MESSAGE,
        sender: Some(&sender),
        recipients: &recipients,
    };
    let ids = fixture.store.enqueue(message, NOW).expect("enqueue");
    assert_eq!(ids.len(), 2);

    let due = fixture.store.due_outbound(NOW, 10).expect("due").rows;
    assert_eq!(due.len(), 2);
    assert!(
        due.iter()
            .all(|row| row.file == due[0].file && row.attempts == 0)
    );
    assert_eq!(due[0].sender, Some(sender));
    assert_eq!(due[1].recipient, recipients[1]);
    let bytes = fixture.store.outbound_message(&due[0].file).expect("read");
    assert_eq!(bytes, MESSAGE);
    assert_eq!(
        queue_files(fixture.directory.path()),
        vec![due[0].file.clone()]
    );
}

#[test]
fn the_null_sender_and_an_empty_recipient_list() {
    let mut fixture = fixture();
    let recipients = [address("mail@rsalehin24.me")];
    let bounce = NewOutbound {
        bytes: MESSAGE,
        sender: None,
        recipients: &recipients,
    };
    fixture.store.enqueue(bounce, NOW).expect("enqueue");
    let due = fixture.store.due_outbound(NOW, 10).expect("due").rows;
    assert_eq!(due[0].sender, None);

    let nobody = NewOutbound {
        bytes: MESSAGE,
        sender: None,
        recipients: &[],
    };
    let refused = fixture.store.enqueue(nobody, NOW);
    assert!(matches!(refused, Err(StoreError::NoRecipients)));
    assert_eq!(queue_files(fixture.directory.path()).len(), 1);
}

#[test]
fn a_postponed_recipient_waits_and_counts_its_attempts() {
    let mut fixture = fixture();
    let recipients = [address("a@example.com"), address("b@example.com")];
    let message = NewOutbound {
        bytes: MESSAGE,
        sender: None,
        recipients: &recipients,
    };
    let ids = fixture.store.enqueue(message, NOW).expect("enqueue");
    fixture
        .store
        .postpone_outbound(ids[0], NOW + 60, "451 try later")
        .expect("postpone");

    let now = fixture.store.due_outbound(NOW, 10).expect("due").rows;
    assert_eq!(
        now.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![ids[1]]
    );
    let later = fixture.store.due_outbound(NOW + 60, 10).expect("due").rows;
    assert_eq!(later.len(), 2);
    let postponed = later.iter().find(|row| row.id == ids[0]).expect("row");
    assert_eq!(
        (postponed.attempts, postponed.last_error.as_str()),
        (1, "451 try later")
    );
    assert_eq!(
        fixture
            .store
            .due_outbound(NOW + 60, 1)
            .expect("due")
            .rows
            .len(),
        1
    );

    let missing = fixture.store.postpone_outbound(OutboundId(999), NOW, "x");
    assert!(matches!(missing, Err(StoreError::NotFound)));
}

#[test]
fn the_file_goes_with_its_last_recipient() {
    let mut fixture = fixture();
    let recipients = [address("a@example.com"), address("b@example.com")];
    let message = NewOutbound {
        bytes: MESSAGE,
        sender: None,
        recipients: &recipients,
    };
    let ids = fixture.store.enqueue(message, NOW).expect("enqueue");
    fixture.store.dequeue(ids[0]).expect("first");
    assert_eq!(queue_files(fixture.directory.path()).len(), 1);
    fixture.store.dequeue(ids[1]).expect("second");
    assert!(queue_files(fixture.directory.path()).is_empty());
    assert!(matches!(
        fixture.store.dequeue(ids[1]),
        Err(StoreError::NotFound)
    ));
}

#[test]
fn queued_mail_survives_a_restart_and_repair_sets_strays_aside() {
    let mut fixture = fixture();
    let recipients = [address("a@example.com")];
    let message = NewOutbound {
        bytes: MESSAGE,
        sender: None,
        recipients: &recipients,
    };
    fixture.store.enqueue(message, NOW).expect("enqueue");
    let kept = fixture.store.due_outbound(NOW, 10).expect("due").rows;
    let queue = fixture.directory.path().join("queue");
    // A file written before a crash, with no row: the sender never heard 250.
    let stray = "0123456789abcdef0123456789abcdef";
    fs::write(queue.join(stray), b"half").expect("stray");
    fs::write(queue.join("notes.txt"), b"x").expect("unexpected");
    // A row whose file was lost.
    let lost = fixture.store.enqueue(message, NOW).expect("enqueue");
    let lost_file = fixture
        .store
        .due_outbound(NOW, 10)
        .expect("due")
        .rows
        .into_iter()
        .find(|row| row.id == lost[0])
        .expect("row")
        .file;
    fs::remove_file(queue.join(&lost_file)).expect("remove");

    let mut fixture = fixture.reopen();
    let report = fixture.store.repair().expect("repair");
    assert_eq!(report.quarantined_files, 1);
    assert_eq!(report.missing_files, vec![format!("queue/{lost_file}")]);
    assert_eq!(
        report.unexpected_entries,
        vec!["queue/notes.txt".to_owned()]
    );
    let quarantined = fixture.store.quarantined().expect("list");
    assert_eq!(quarantined[0].id, format!("queue/{stray}"));
    assert_eq!(quarantined[0].owner, None);
    let after = fixture.store.due_outbound(NOW, 10).expect("due").rows;
    assert_eq!(after.len(), 2);
    assert_eq!(after[0], kept[0]);
}

#[test]
fn an_unreadable_row_is_parked_and_the_rest_still_come() {
    let mut fixture = fixture();
    let recipients = [address("a@example.com"), address("b@example.com")];
    let message = NewOutbound {
        bytes: MESSAGE,
        sender: None,
        recipients: &recipients,
    };
    let ids = fixture.store.enqueue(message, NOW).expect("enqueue");
    fixture
        .store
        .connection
        .execute(
            "UPDATE outbound SET recipient = 'not an address' WHERE id = ?1",
            [ids[0].0],
        )
        .expect("corrupt");
    let due = fixture.store.due_outbound(NOW, 10).expect("due");
    assert_eq!((due.parked, due.rows.len()), (1, 1));
    assert_eq!(due.rows[0].id, ids[1]);
    let later = fixture.store.due_outbound(i64::MAX, 10).expect("due");
    assert_eq!((later.parked, later.rows.len()), (0, 1));
}

#[test]
fn a_given_up_recipient_stays_due_for_its_bounce() {
    let mut fixture = fixture();
    let recipients = [address("a@example.com")];
    let message = NewOutbound {
        bytes: MESSAGE,
        sender: None,
        recipients: &recipients,
    };
    let ids = fixture.store.enqueue(message, NOW).expect("enqueue");
    fixture
        .store
        .give_up_outbound(ids[0], "550 gone")
        .expect("give up");
    let due = fixture.store.due_outbound(NOW, 10).expect("due").rows;
    assert!(due[0].bounce_pending);
    assert_eq!(due[0].last_error, "550 gone");
    let missing = fixture.store.give_up_outbound(OutboundId(999), "x");
    assert!(matches!(missing, Err(StoreError::NotFound)));
}
