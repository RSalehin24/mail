//! Running the built program as a server.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

pub const PROGRAM: &str = env!("CARGO_BIN_EXE_mailadmin");

/// A configuration whose data directory is `directory/data` and whose port is chosen by the
/// system.
pub fn config(directory: &Path) -> PathBuf {
    let path = directory.join("config.toml");
    let data = directory.join("data");
    std::fs::write(
        &path,
        format!(
            "hostname = \"mail.rsalehin24.me\"\nprimary_domain = \"rsalehin24.me\"\n\
             postmaster = \"mail@rsalehin24.me\"\ndata_directory = \"{}\"\n\
             [smtp]\nlisten = \"127.0.0.1:0\"\n",
            data.display()
        ),
    )
    .expect("config");
    path
}

/// A running server, killed when dropped.
pub struct Server {
    pub child: Child,
    listening: HashMap<String, SocketAddr>,
}

impl Server {
    /// Starts the server and waits for the addresses it logs; SMTP is announced last.
    pub fn start(config: &Path) -> Self {
        let mut child = Command::new(PROGRAM)
            .args(["serve", "--config"])
            .arg(config)
            .stdout(Stdio::piped())
            .spawn()
            .expect("start");
        let mut output = BufReader::new(child.stdout.take().expect("pipe")).lines();
        let mut listening = HashMap::new();
        for line in output.by_ref().map_while(Result::ok) {
            if let Some((component, address)) = listener_in(&line) {
                let last = component == "smtp";
                listening.insert(component, address);
                if last {
                    break;
                }
            }
        }
        assert!(listening.contains_key("smtp"), "no listening line");
        // Keep reading, or the server's later log lines would hit a closed pipe.
        std::thread::spawn(move || output.map_while(Result::ok).for_each(drop));
        Self { child, listening }
    }

    /// Where a listener (`smtp` or `imap`) is.
    pub fn address(&self, component: &str) -> SocketAddr {
        *self.listening.get(component).expect("listener")
    }
}

/// The component and address of a "listening" log line.
fn listener_in(line: &str) -> Option<(String, SocketAddr)> {
    let value = |key: &str| {
        let (_, rest) = line.split_once(&format!("\"{key}\":\""))?;
        rest.split('"').next()
    };
    Some((
        value("component")?.to_owned(),
        value("address")?.parse().ok()?,
    ))
}

impl Drop for Server {
    fn drop(&mut self) {
        // Already stopped is fine; nothing useful can be done about other failures here.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
