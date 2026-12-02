//! A server with real storage on a loopback port, and a small SMTP client.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mailadmin_auth::{Arrival, Verdict};
use mailadmin_core::Address;
use mailadmin_net::{
    ConnectionLimits, DeliverySettings, Judge, LocalDelivery, SmtpServer, SmtpSettings, Storage,
    Timeouts,
};
use mailadmin_smtp::Limits;
use mailadmin_store::Store;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

/// Stands in for the sender checks: mail from a `spam.example` sender is junk.
struct BySender;

impl Judge for BySender {
    async fn judge(&self, arrival: Arrival<'_>) -> Verdict {
        let junk = arrival
            .sender
            .is_some_and(|sender| sender.ends_with("@spam.example"));
        Verdict {
            junk,
            reason: junk.then_some("test"),
            header: format!("Authentication-Results: mail.rsalehin24.me; test={junk}\r\n"),
        }
    }
}

/// Creates (or opens) a store with the two mailboxes the tests send to.
pub fn open_store(directory: &Path) -> Store {
    let mut store = Store::open(directory).expect("open");
    store
        .ensure_primary_domain("rsalehin24.me", 1)
        .expect("domain");
    for mailbox in ["mail@rsalehin24.me", "other@rsalehin24.me"] {
        let address = Address::parse(mailbox).expect("address");
        if store.find_account(&address).expect("find").is_none() {
            store.create_account(&address, 1).expect("account");
        }
    }
    store
}

/// The bytes of every message in a mailbox's INBOX.
pub fn inbox_messages(store: &Store, mailbox: &str) -> Vec<Vec<u8>> {
    folder_messages(store, mailbox, "INBOX")
}

/// The bytes of every message in one folder of a mailbox.
pub fn folder_messages(store: &Store, mailbox: &str, folder: &str) -> Vec<Vec<u8>> {
    let address = Address::parse(mailbox).expect("address");
    let account = store
        .find_account(&address)
        .expect("find")
        .expect("account");
    let found = store
        .folder_id(account, folder)
        .expect("query")
        .expect("folder");
    let messages = store.messages(found).expect("list");
    messages
        .iter()
        .map(|message| store.read(found, message.uid).expect("read"))
        .collect()
}

pub struct Server {
    pub address: SocketAddr,
    store: Arc<Mutex<Store>>,
    data: PathBuf,
    // Removed when the server is dropped.
    _directory: Option<TempDir>,
}

impl Server {
    pub async fn start() -> Self {
        let directory = tempfile::tempdir().expect("temporary directory");
        let mut server = Self::start_in(directory.path()).await;
        server._directory = Some(directory);
        server
    }

    pub async fn start_in(data: &Path) -> Self {
        let mut opened = open_store(data);
        opened.repair().expect("repair");
        let store = Arc::new(Mutex::new(opened));
        let spool = data.join("spool");
        let delivery = LocalDelivery::new(
            Storage {
                store: Arc::clone(&store),
                spool_directory: &spool,
                changes: mailadmin_net::Changes::new(),
            },
            DeliverySettings {
                hostname: "mail.rsalehin24.me".to_owned(),
                postmaster: Address::parse("mail@rsalehin24.me").expect("address"),
            },
            BySender,
        )
        .expect("delivery");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let server = SmtpServer::new(settings(), delivery, None);
        tokio::spawn(server.serve(listener, std::future::pending()));
        Self {
            address,
            store,
            data: data.to_path_buf(),
            _directory: None,
        }
    }

    pub fn inbox(&self, mailbox: &str) -> Vec<Vec<u8>> {
        inbox_messages(&self.store.lock().expect("lock"), mailbox)
    }

    pub fn junk(&self, mailbox: &str) -> Vec<Vec<u8>> {
        folder_messages(&self.store.lock().expect("lock"), mailbox, "Junk")
    }

    pub fn store(&self) -> std::sync::MutexGuard<'_, Store> {
        self.store.lock().expect("lock")
    }

    pub fn directory(&self) -> &Path {
        &self.data
    }

    pub fn spool(&self) -> PathBuf {
        self.data.join("spool")
    }
}

fn settings() -> SmtpSettings {
    SmtpSettings {
        hostname: "mail.rsalehin24.me".to_owned(),
        limits: Limits::default(),
        connections: ConnectionLimits::default(),
        timeouts: Timeouts {
            greeting_delay: Duration::from_millis(5),
            command: Duration::from_secs(20),
            data: Duration::from_secs(20),
            session: Duration::from_secs(60),
        },
        drain: Duration::from_millis(100),
        listener: mailadmin_smtp::Listener::Inbound,
    }
}

pub struct Client(BufReader<TcpStream>);

impl Client {
    pub async fn connect(address: SocketAddr) -> Self {
        Self::try_connect(address).await.expect("connect")
    }

    /// `None` if the server is gone.
    pub async fn try_connect(address: SocketAddr) -> Option<Self> {
        let stream = TcpStream::connect(address).await.ok()?;
        let mut client = Self(BufReader::new(stream));
        client.reply().await?;
        Some(client)
    }

    async fn reply(&mut self) -> Option<String> {
        let mut text = String::new();
        loop {
            let mut line = String::new();
            let read = timeout(Duration::from_secs(20), self.0.read_line(&mut line))
                .await
                .expect("reply in time");
            // A reply cut off by the server dying is no reply.
            if read.ok()? == 0 || !line.ends_with('\n') {
                return None;
            }
            text.push_str(&line);
            if line.as_bytes().get(3) != Some(&b'-') {
                return Some(text);
            }
        }
    }

    async fn try_ask(&mut self, bytes: &str) -> Option<String> {
        self.0.write_all(bytes.as_bytes()).await.ok()?;
        self.reply().await
    }

    pub async fn ask(&mut self, bytes: &str) -> String {
        self.try_ask(bytes).await.expect("reply")
    }

    /// Sends one message; returns the reply that ended the attempt. `body` ends with CR LF.
    pub async fn try_send_message(
        &mut self,
        sender: &str,
        recipients: &[&str],
        body: &str,
    ) -> Option<String> {
        let mut commands = vec![
            "EHLO client\r\n".to_owned(),
            format!("MAIL FROM:<{sender}>\r\n"),
        ];
        commands.extend(recipients.iter().map(|r| format!("RCPT TO:<{r}>\r\n")));
        commands.push("DATA\r\n".to_owned());
        for command in commands {
            let reply = self.try_ask(&command).await?;
            if !reply.starts_with('2') && !reply.starts_with("354") {
                return Some(reply);
            }
        }
        let stuffed: String = body
            .split_inclusive("\r\n")
            .map(|line| {
                if line.starts_with('.') {
                    format!(".{line}")
                } else {
                    line.to_owned()
                }
            })
            .collect();
        self.try_ask(&format!("{stuffed}.\r\n")).await
    }

    pub async fn send_message(&mut self, sender: &str, recipients: &[&str], body: &str) -> String {
        self.try_send_message(sender, recipients, body)
            .await
            .expect("reply")
    }
}
