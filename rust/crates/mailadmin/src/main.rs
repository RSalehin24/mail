//! `mailadmin`: the single mail application.
//!
//! Stage R0 only proves the build: the command line has `--version` and `selftest`, which
//! exercise every approved dependency (runtime, TLS provider, SQLite) and report resource use.

mod backups;
mod bootstrap;
mod certificates;
mod check_config;
mod config;
mod data_directory;
mod dns_update;
mod health;
mod quarantine;
mod restore_mailbox;
mod secrets;
mod selftest;
mod serve;
mod settings;
mod setup_mode;
mod ui;

use std::io::Write as _;
use std::process::ExitCode;

const USAGE: &str =
    "usage: mailadmin --version | selftest | serve --config FILE | serve --test-mode [ADDRESS]
       \
                     mailadmin quarantine list DATA_DIR | restore DATA_DIR ID [MAILBOX]
       \
                     mailadmin bootstrap DATA_DIR
       \
                     mailadmin check-config --config FILE [--secrets FILE]
       \
                     mailadmin renew-certificate --config FILE [--secrets FILE] [--force]
       \
                     mailadmin dns-update --config FILE [--secrets FILE] [--dry-run]
       \
                     mailadmin restore-mailbox DATA_DIR ID
       \
                     mailadmin restore-backup --config FILE [--secrets FILE] [--snapshot ID] TARGET_DIR
       \
                     mailadmin back-up --config FILE [--secrets FILE]";
const DEFAULT_TEST_ADDRESS: &str = "127.0.0.1:0";

fn main() -> ExitCode {
    // `args_os`: a non-UTF-8 argument must end in the usage message, not a panic.
    let arguments: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|value| value.to_string_lossy().into_owned())
        .collect();
    match arguments
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["--version"] => print_line(&format!("mailadmin {}", env!("CARGO_PKG_VERSION"))),
        ["--print-assets"] => report(ui::print_assets()),
        ["selftest"] => run_selftest(),
        ["quarantine", rest @ ..] => report(quarantine::run(rest)),
        ["bootstrap", rest @ ..] => report(bootstrap::run(rest)),
        ["check-config", rest @ ..] => report(check_config::run(rest)),
        ["renew-certificate", rest @ ..] => report(certificates::run(rest)),
        ["dns-update", rest @ ..] => report(dns_update::run(rest)),
        ["restore-mailbox", rest @ ..] => report(restore_mailbox::run(rest)),
        ["restore-backup", rest @ ..] => report(backups::run_restore(rest)),
        ["back-up", rest @ ..] => report(backups::run_back_up(rest)),
        ["serve", "--config", path] => match serve::run(path) {
            // Not a failure: setup is saved and systemd starts the server again.
            Err(error) if error.is::<setup_mode::RestartRequested>() => {
                eprintln!("{error}");
                ExitCode::from(setup_mode::RESTART_STATUS)
            }
            outcome => report_failure(outcome),
        },
        ["serve", "--test-mode"] => run_test_server(DEFAULT_TEST_ADDRESS),
        ["serve", "--test-mode", address] => run_test_server(address),
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn run_selftest() -> ExitCode {
    match selftest::run() {
        Ok(report) => print_line(&report),
        Err(error) => {
            eprintln!("selftest failed: {error}");
            ExitCode::FAILURE
        }
    }
}

fn report_failure(outcome: Result<(), Box<dyn std::error::Error>>) -> ExitCode {
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn report(outcome: Result<String, Box<dyn std::error::Error>>) -> ExitCode {
    match outcome {
        Ok(text) => print_line(&text),
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// `println!` panics when stdout is closed or full; report that as a failure instead.
fn print_line(line: &str) -> ExitCode {
    match writeln!(std::io::stdout(), "{line}") {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

fn run_test_server(address: &str) -> ExitCode {
    match serve_test_mode(address) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("test server failed: {error}");
            ExitCode::FAILURE
        }
    }
}

fn serve_test_mode(address: &str) -> Result<(), Box<dyn std::error::Error>> {
    let address = health::loopback_address(address)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind(address).await?;
        writeln!(std::io::stdout(), "listening on {}", listener.local_addr()?)?;
        health::serve(listener).await;
        Ok(())
    })
}
