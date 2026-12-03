//! IMAP over real TLS connections.

#![allow(clippy::expect_used, clippy::panic)]

mod tls_support;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mailadmin_auth::PasswordHasher;
use mailadmin_core::{Address, Secret};
use mailadmin_net::{
    Changes, ConnectionLimits, ImapBackend, ImapServer, ImapSettings, ImapTimeouts, SignIn,
    TlsSource,
};
use mailadmin_store::{Event, Flags, NewMessage, Store};
use tls_support::{certificate, connector};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::time::{Instant, sleep, timeout};

const MAILBOX: &str = "mail@rsalehin24.me";
const PASSWORD: &str = "correct horse battery";
/// `AUTHENTICATE PLAIN` data for the mailbox and password above.
const PLAIN: &str = "AG1haWxAcnNhbGVoaW4yNC5tZQBjb3JyZWN0IGhvcnNlIGJhdHRlcnk=";

type Stream = BufReader<tokio_rustls::client::TlsStream<TcpStream>>;

struct Server {
    address: SocketAddr,
    chain: Vec<u8>,
    store: Arc<Mutex<Store>>,
    changes: Changes,
    stop: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
    _directory: tempfile::TempDir,
}

fn settings() -> ImapSettings {
    ImapSettings {
        connections: ConnectionLimits {
            total: 20,
            per_client: 18,
        },
        timeouts: ImapTimeouts {
            sign_in: Duration::from_secs(20),
            quiet: Duration::from_secs(20),
            idle: Duration::from_secs(20),
            write: Duration::from_secs(20),
        },
        drain: Duration::from_secs(2),
    }
}

async fn start_with(settings: ImapSettings) -> Server {
    let directory = tempfile::tempdir().expect("temporary directory");
    let mut store = Store::open(&directory.path().join("data")).expect("open");
    store
        .ensure_primary_domain("rsalehin24.me", 1)
        .expect("domain");
    let address = Address::parse(MAILBOX).expect("address");
    store.create_account(&address, 1).expect("account");
    let hasher = Arc::new(PasswordHasher::new());
    let hash = hasher
        .hash(&Secret::new(PASSWORD.to_owned()))
        .expect("hash");
    store
        .set_password_hash(&address, &hash, 1)
        .expect("password");
    let store = Arc::new(Mutex::new(store));
    let pair = certificate(directory.path(), "mail.example.org");
    let tls = Arc::new(TlsSource::from_pem(&pair.chain, &pair.key).expect("tls"));
    let changes = Changes::new();
    let backend = ImapBackend {
        store: Arc::clone(&store),
        sign_in: SignIn::new(Arc::clone(&store), hasher),
        changes: changes.clone(),
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let bound = listener.local_addr().expect("address");
    let (stop, stopped) = oneshot::channel();
    let server = ImapServer::new(settings, backend, tls);
    let task = tokio::spawn(server.serve(listener, async {
        let _ = stopped.await;
    }));
    Server {
        address: bound,
        chain: pair.chain,
        store,
        changes,
        stop: Some(stop),
        task,
        _directory: directory,
    }
}

async fn start() -> Server {
    start_with(settings()).await
}

impl Server {
    async fn connect(&self) -> Client {
        let socket = TcpStream::connect(self.address).await.expect("connect");
        let name = "mail.example.org".try_into().expect("name");
        let stream = connector(&self.chain, &rustls::version::TLS13)
            .connect(name, socket)
            .await
            .expect("handshake");
        let mut client = Client {
            stream: BufReader::new(stream),
            tag: 0,
        };
        let greeting = client.line().await;
        assert!(greeting.starts_with("* OK [CAPABILITY"), "{greeting}");
        client
    }

    async fn signed_in(&self) -> Client {
        let mut client = self.connect().await;
        let reply = client
            .command(&format!("LOGIN {MAILBOX} \"{PASSWORD}\""))
            .await;
        assert!(reply.contains(" OK "), "{reply}");
        client
    }

    fn deliver(&self, bytes: &str) {
        let mut store = self.store.lock().expect("lock");
        let address = Address::parse(MAILBOX).expect("address");
        let account = store
            .find_account(&address)
            .expect("find")
            .expect("account");
        let inbox = store
            .folder_id(account, "INBOX")
            .expect("query")
            .expect("inbox");
        let message = NewMessage {
            bytes: bytes.as_bytes(),
            internal_date: 1_764_547_200,
            flags: Flags::default(),
        };
        store.deliver(inbox, message).expect("deliver");
        drop(store);
        self.changes.announce();
    }
}

struct Client {
    stream: Stream,
    tag: u32,
}

impl Client {
    /// One line; empty when the server has closed.
    async fn line(&mut self) -> String {
        let mut line = String::new();
        let read = timeout(Duration::from_secs(20), self.stream.read_line(&mut line))
            .await
            .expect("a line in time");
        if read.unwrap_or(0) == 0 {
            return String::new();
        }
        line
    }

    async fn send(&mut self, bytes: &str) {
        self.stream
            .write_all(bytes.as_bytes())
            .await
            .expect("write");
        self.stream.flush().await.expect("flush");
    }

    /// Everything up to and including the line that starts with `start`.
    async fn until(&mut self, start: &str) -> String {
        let mut all = String::new();
        loop {
            let line = self.line().await;
            all.push_str(&line);
            if line.is_empty() || line.starts_with(start) {
                return all;
            }
        }
    }

    async fn command(&mut self, command: &str) -> String {
        self.tag += 1;
        let tag = format!("t{}", self.tag);
        self.send(&format!("{tag} {command}\r\n")).await;
        self.until(&format!("{tag} ")).await
    }
}

#[tokio::test]
async fn a_client_signs_in_reads_a_message_and_leaves() {
    let server = start().await;
    server.deliver("Subject: hello\r\n\r\nthe body\r\n");
    let mut client = server.connect().await;
    let wrong = client
        .command(&format!("LOGIN {MAILBOX} wrong-password-entirely"))
        .await;
    assert!(wrong.contains("NO [AUTHENTICATIONFAILED]"), "{wrong}");
    let unknown = client
        .command(&format!("LOGIN nobody@rsalehin24.me \"{PASSWORD}\""))
        .await;
    assert!(unknown.contains("NO [AUTHENTICATIONFAILED]"), "{unknown}");
    let failures = server
        .store
        .lock()
        .expect("store")
        .events_since(Event::SignInFailure, 0)
        .expect("events");
    assert_eq!(failures, 2);
    assert!(client.command("SELECT INBOX").await.contains(" BAD "));
    let signed_in = client
        .command(&format!("LOGIN {MAILBOX} \"{PASSWORD}\""))
        .await;
    assert!(signed_in.contains(" OK "), "{signed_in}");
    assert!(client.command("SELECT INBOX").await.contains("1 EXISTS"));
    let fetched = client.command("FETCH 1 BODY[]").await;
    assert!(
        fetched.contains("{28}\r\nSubject: hello\r\n\r\nthe body\r\n"),
        "{fetched}"
    );
    let bye = client.command("LOGOUT").await;
    assert!(bye.starts_with("* BYE"), "{bye}");
    assert_eq!(client.line().await, "");
}

#[tokio::test]
async fn authenticate_plain_works_with_and_without_an_initial_response() {
    let server = start().await;
    let mut client = server.connect().await;
    let reply = client.command(&format!("AUTHENTICATE PLAIN {PLAIN}")).await;
    assert!(reply.contains(" OK "), "{reply}");

    let mut client = server.connect().await;
    client.send("a AUTHENTICATE PLAIN\r\n").await;
    let prompt = client.line().await;
    assert!(prompt.starts_with('+'), "{prompt}");
    client.send(&format!("{PLAIN}\r\n")).await;
    assert!(client.until("a ").await.contains("a OK "));
    assert!(client.command("SELECT INBOX").await.contains(" OK "));

    let mut client = server.connect().await;
    client.send("a AUTHENTICATE PLAIN\r\n").await;
    client.line().await;
    client.send("*\r\n").await;
    assert!(client.until("a ").await.contains("a BAD "));
    assert!(client.command("NOOP").await.contains(" OK "));
    assert!(
        client
            .command("AUTHENTICATE CRAM-MD5")
            .await
            .contains(" NO ")
    );
}

#[tokio::test]
async fn append_takes_both_kinds_of_literal() {
    let server = start().await;
    let mut client = server.signed_in().await;
    // Synchronising: the client waits to be asked.
    client.send("a APPEND INBOX {17}\r\n").await;
    assert!(client.line().await.starts_with('+'));
    client.send("Subject: one\r\n\r\n!\r\n").await;
    assert!(client.until("a ").await.contains("APPENDUID"));
    // LITERAL+: it does not.
    let reply = client
        .command("APPEND INBOX (\\Seen) {17+}\r\nSubject: two\r\n\r\n!")
        .await;
    assert!(reply.contains("APPENDUID"), "{reply}");
    assert!(
        client
            .command("STATUS INBOX (MESSAGES)")
            .await
            .contains("MESSAGES 2")
    );
}

#[tokio::test]
async fn a_command_that_cannot_be_understood_is_refused_under_its_tag() {
    let server = start().await;
    let mut client = server.signed_in().await;
    // IMAP literals cannot carry NUL.
    for command in ["a NONSENSE", "b APPEND INBOX {3+}\r\nx\0y", "c FETCH"] {
        client.send(&format!("{command}\r\n")).await;
        let tag = &command[..1];
        let reply = client.until(&format!("{tag} ")).await;
        assert!(
            reply.contains(&format!("{tag} BAD ")),
            "{command:?}: {reply}"
        );
    }
    assert!(client.command("NOOP").await.contains(" OK "));
}

#[tokio::test]
async fn pipelined_commands_are_answered_in_order() {
    let server = start().await;
    server.deliver("Subject: x\r\n\r\ny\r\n");
    let mut client = server.signed_in().await;
    client
        .send("a SELECT INBOX\r\nb FETCH 1 FLAGS\r\nc NOOP\r\nd LOGOUT\r\n")
        .await;
    let all = client.until("d ").await;
    let at = |tag: &str| {
        all.find(&format!("\n{tag} OK"))
            .unwrap_or_else(|| panic!("{all}"))
    };
    assert!(
        at("a") < at("b") && at("b") < at("c") && at("c") < at("d"),
        "{all}"
    );
}

#[tokio::test]
async fn idle_reports_new_mail_within_a_second() {
    let server = start().await;
    let mut client = server.signed_in().await;
    client.command("SELECT INBOX").await;
    client.send("i IDLE\r\n").await;
    assert!(client.line().await.starts_with('+'));
    sleep(Duration::from_millis(100)).await;
    let delivered = Instant::now();
    server.deliver("Subject: new\r\n\r\n");
    let told = client.until("* 1 EXISTS").await;
    assert!(told.contains("* 1 EXISTS"), "{told}");
    assert!(delivered.elapsed() < Duration::from_secs(1));
    client.send("DONE\r\n").await;
    assert!(client.until("i ").await.contains("i OK "));
    assert!(client.command("FETCH 1 UID").await.contains("UID 1"));
}

#[tokio::test]
async fn one_client_sees_what_another_does() {
    let server = start().await;
    server.deliver("Subject: shared\r\n\r\n");
    let mut watcher = server.signed_in().await;
    watcher.command("SELECT INBOX").await;
    watcher.send("i IDLE\r\n").await;
    watcher.line().await;
    let mut other = server.signed_in().await;
    other.command("SELECT INBOX").await;
    other.command("STORE 1 +FLAGS (\\Seen)").await;
    assert!(watcher.until("* 1 FETCH").await.contains("\\Seen"));
    other.command("STORE 1 +FLAGS (\\Deleted)").await;
    other.command("EXPUNGE").await;
    assert!(watcher.until("* 1 EXPUNGE").await.contains("* 1 EXPUNGE"));
}

#[tokio::test]
async fn a_stranger_cannot_send_much_before_signing_in() {
    let server = start().await;
    let mut client = server.connect().await;
    client.send("a LOGIN user {9000+}\r\n").await;
    // The server may close before all of it is written.
    let _ = client.stream.write_all(&vec![b'x'; 9000]).await;
    let _ = client.stream.flush().await;
    let reply = client.until("* BYE").await;
    assert!(reply.contains("* BYE"), "{reply}");
}

#[tokio::test]
async fn an_oversized_literal_is_refused() {
    let server = start().await;
    let mut client = server.signed_in().await;
    client.send("a APPEND INBOX {99999999}\r\n").await;
    assert!(client.until("a ").await.contains("a BAD "));
    assert!(client.command("NOOP").await.contains(" OK "));
}

#[tokio::test]
async fn repeated_wrong_passwords_are_slowed_down() {
    let server = start().await;
    let mut client = server.connect().await;
    for _ in 0..5 {
        let reply = client
            .command(&format!("LOGIN {MAILBOX} wrong-password-entirely"))
            .await;
        assert!(reply.contains("AUTHENTICATIONFAILED"), "{reply}");
    }
    // Even the right password has to wait now.
    let blocked = client
        .command(&format!("LOGIN {MAILBOX} \"{PASSWORD}\""))
        .await;
    assert!(blocked.contains("NO too many failures"), "{blocked}");
}

#[tokio::test]
async fn parallel_guesses_are_counted_like_one_after_another() {
    let server = start().await;
    let mut clients = Vec::new();
    for _ in 0..15 {
        clients.push(server.connect().await);
    }
    for client in &mut clients {
        client
            .send(&format!("a LOGIN {MAILBOX} wrong-password-entirely\r\n"))
            .await;
    }
    let mut checked = 0;
    for client in &mut clients {
        let reply = client.until("a ").await;
        checked += usize::from(reply.contains("AUTHENTICATIONFAILED"));
    }
    assert!(checked <= 5, "{checked}");
}

#[tokio::test]
async fn many_clients_signing_in_together_with_the_right_password_all_get_in() {
    let server = start().await;
    let mut clients = Vec::new();
    for _ in 0..10 {
        clients.push(server.connect().await);
    }
    for client in &mut clients {
        client
            .send(&format!("a LOGIN {MAILBOX} \"{PASSWORD}\"\r\n"))
            .await;
    }
    for client in &mut clients {
        let reply = client.until("a ").await;
        assert!(reply.contains("a OK "), "{reply}");
    }
}

#[tokio::test]
async fn a_chatty_client_cannot_outstay_the_time_to_sign_in() {
    let mut short = settings();
    short.timeouts.sign_in = Duration::from_millis(600);
    let server = start_with(short).await;
    let mut client = server.connect().await;
    let started = Instant::now();
    let mut told = String::new();
    while !told.contains("* BYE") && started.elapsed() < Duration::from_secs(5) {
        if client.stream.write_all(b"a NOOP\r\n").await.is_err() {
            break;
        }
        let line = client.line().await;
        if line.is_empty() {
            break;
        }
        told.push_str(&line);
    }
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn only_append_may_be_large() {
    let server = start().await;
    let mut client = server.signed_in().await;
    client.command("SELECT INBOX").await;
    let endless = format!("a FETCH 1 ({}UID)\r\n", "UID ".repeat(1 << 18));
    // The server may close before all of it is written.
    let _ = client.stream.write_all(endless.as_bytes()).await;
    let _ = client.stream.flush().await;
    assert!(client.until("* BYE").await.contains("* BYE"));

    let mut client = server.signed_in().await;
    client.send("a SEARCH TEXT {1000000+}\r\n").await;
    assert!(client.until("* BYE").await.contains("* BYE"));
}

#[tokio::test]
async fn large_messages_go_in_and_come_out_and_the_connection_carries_on() {
    let server = start().await;
    let body = format!("Subject: large\r\n\r\n{}", "y".repeat(3_000_000));
    for _ in 0..2 {
        let mut client = server.signed_in().await;
        client.command("SELECT INBOX").await;
        let reply = client
            .command(&format!("APPEND INBOX {{{}+}}\r\n{body}", body.len()))
            .await;
        assert!(reply.contains("APPENDUID"), "{}", reply.len());
        let fetched = client.command("FETCH 1 BODY.PEEK[]").await;
        assert!(fetched.len() > body.len() && fetched.contains(" OK "));
        // The framing was renewed; the connection goes on, with pipelining too.
        client.send("b NOOP\r\nc FETCH 1 UID\r\n").await;
        let rest = client.until("c ").await;
        assert!(rest.contains("b OK ") && rest.contains("UID 1"), "{rest}");
    }
}

#[tokio::test]
async fn a_stalled_upload_does_not_block_other_large_commands() {
    let server = start().await;
    let mut stalled = server.signed_in().await;
    stalled.send("a APPEND INBOX {3000000+}\r\n").await;
    stalled.send(&"x".repeat(1_500_000)).await;
    let mut other = server.signed_in().await;
    let body = "y".repeat(2_000_000);
    let reply = other
        .command(&format!("APPEND INBOX {{{}+}}\r\n{body}", body.len()))
        .await;
    assert!(reply.contains("APPENDUID"), "{reply}");
}

#[tokio::test]
async fn nothing_a_stranger_announces_makes_the_server_wait_for_it() {
    let server = start().await;
    for lines in [
        "+ APPEND x {30000000}\r\n",
        "a AUTHENTICATE PLAIN\r\nx APPEND {30000000}\r\n",
        "a APPEND INBOX {4000000000+}\r\n",
    ] {
        let mut client = server.connect().await;
        client.send(lines).await;
        let told = client.until("* BYE").await;
        assert!(told.contains("* BYE"), "{lines:?}: {told}");
    }
}

#[tokio::test]
async fn a_silent_upload_gives_its_share_back() {
    let mut quick = settings();
    quick.timeouts.write = Duration::from_millis(700);
    let server = start_with(quick).await;
    let mut silent = server.signed_in().await;
    silent.send("a APPEND INBOX {26000000+}\r\n").await;
    assert!(silent.until("* BYE").await.contains("* BYE"));
    let mut other = server.signed_in().await;
    let body = "y".repeat(9_000_000);
    let reply = other
        .command(&format!("APPEND INBOX {{{}+}}\r\n{body}", body.len()))
        .await;
    assert!(reply.contains("APPENDUID"), "{reply}");
}

#[tokio::test]
async fn bad_authentication_data_ends_the_command_under_its_tag() {
    let server = start().await;
    let mut client = server.connect().await;
    client.send("a AUTHENTICATE PLAIN\r\n").await;
    client.line().await;
    client.send("!!!not-base64\r\n").await;
    assert!(client.until("a ").await.contains("a BAD "));
    assert!(client.command("NOOP").await.contains(" OK "));
}

#[tokio::test]
async fn an_account_may_only_hold_so_many_connections() {
    let server = start().await;
    let mut held = Vec::new();
    for _ in 0..15 {
        held.push(server.signed_in().await);
    }
    let mut one_more = server.connect().await;
    let reply = one_more
        .command(&format!("LOGIN {MAILBOX} \"{PASSWORD}\""))
        .await;
    assert!(reply.contains("too many connections"), "{reply}");
    held.pop();
    sleep(Duration::from_millis(300)).await;
    server.signed_in().await;
}

#[tokio::test]
async fn silence_before_signing_in_ends_the_connection() {
    let mut short = settings();
    short.timeouts.sign_in = Duration::from_millis(500);
    let server = start_with(short).await;
    let mut client = server.connect().await;
    assert!(client.until("* BYE").await.contains("* BYE"));
}

#[tokio::test]
async fn shutting_down_says_goodbye_even_to_idling_clients() {
    let mut server = start().await;
    let mut client = server.signed_in().await;
    client.command("SELECT INBOX").await;
    client.send("i IDLE\r\n").await;
    client.line().await;
    server
        .stop
        .take()
        .expect("sender")
        .send(())
        .expect("running");
    assert!(client.until("* BYE").await.contains("* BYE"));
    let mut rest = Vec::new();
    let _ = timeout(Duration::from_secs(5), client.stream.read_to_end(&mut rest)).await;
    timeout(Duration::from_secs(5), &mut server.task)
        .await
        .expect("stopped")
        .expect("no panic");
}

#[tokio::test]
async fn only_done_ends_an_idle() {
    let server = start().await;
    let mut client = server.signed_in().await;
    client.send("i IDLE\r\n").await;
    assert!(client.line().await.starts_with('+'));
    client.send("done\r\n").await;
    assert!(client.until("i ").await.contains("i OK "));
    client.send("j IDLE\r\n").await;
    client.line().await;
    client.send("k NOOP\r\n").await;
    let mut rest = Vec::new();
    let closed = timeout(Duration::from_secs(5), client.stream.read_to_end(&mut rest)).await;
    assert!(closed.is_ok(), "still open");
    assert!(!String::from_utf8_lossy(&rest).contains("OK"), "{rest:?}");
}

#[tokio::test]
async fn a_line_ended_by_a_bare_lf_is_not_a_command() {
    let server = start().await;
    let mut client = server.signed_in().await;
    client.send("a NOOP\n").await;
    assert!(client.until("a ").await.contains("a BAD "));
    assert!(client.command("NOOP").await.contains(" OK "));
}

#[tokio::test]
async fn a_client_that_keeps_sending_nonsense_is_sent_away() {
    let server = start().await;
    let mut client = server.connect().await;
    client.send(&"x NONSENSE\r\n".repeat(11)).await;
    let reply = client.until("* BYE").await;
    assert_eq!(reply.matches("x BAD ").count(), 10, "{reply}");
}
