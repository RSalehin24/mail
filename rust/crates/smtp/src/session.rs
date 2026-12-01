//! The inbound session (port 25): which command is allowed when, and what the caller must do.
//!
//! The caller feeds received bytes with [`Session::input`] and carries out every [`Step`] from
//! [`Session::next_step`]. Questions the session cannot answer (is this recipient ours? was
//! the message stored?) come out as steps and are answered with the matching method; until
//! then no further input is looked at, so pipelined commands wait their turn.

use std::collections::VecDeque;

use smtp_proto::{Error as ParseError, Request};

use crate::Reply;
use crate::command;
use crate::framing::{DataDecoder, DataLimits, DataProblem, Line, take_line};

/// RFC 5321 4.5.3.1.6, without the CR LF.
const LONGEST_DATA_LINE: usize = 998;
const LONGEST_COMMAND_LINE: usize = 2046;

/// What one connection may do (docs/plan/03-PROTOCOLS.md section 8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Bytes in one message.
    pub message_size: usize,
    /// Recipients of one message.
    pub recipients: usize,
    /// Messages in one connection.
    pub messages: usize,
    /// Refused commands before the connection is closed.
    pub errors: usize,
    /// Commands that move no mail (`NOOP`, `RSET`, `VRFY`, `HELP`, repeated greetings) before
    /// the connection is closed; a delivered message starts the count again.
    pub idle_commands: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            message_size: 25 * 1024 * 1024,
            recipients: 50,
            messages: 100,
            errors: 20,
            idle_commands: 20,
        }
    }
}

/// How this listener presents itself.
#[derive(Debug, Clone)]
pub struct Config {
    /// The server's name in the greeting and in `EHLO`.
    pub hostname: String,
    /// Limits per connection.
    pub limits: Limits,
    /// Whether `STARTTLS` can be offered.
    pub starttls: bool,
}

/// Who sent a message and to whom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope {
    /// The name the client gave in `HELO` or `EHLO`.
    pub helo: String,
    /// `MAIL FROM` address; `None` for the null sender of a bounce.
    pub sender: Option<String>,
    /// Accepted `RCPT TO` addresses, in order.
    pub recipients: Vec<String>,
    /// Whether the message arrived over TLS.
    pub tls: bool,
}

/// One thing the caller must do, in order.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Send this reply.
    Send(Reply),
    /// Start the TLS handshake, then call [`Session::tls_started`].
    StartTls,
    /// Answer with [`Session::recipient_result`].
    CheckRecipient(String),
    /// A message starts; its data follows.
    Begin(Envelope),
    /// More message data.
    Data(Vec<u8>),
    /// The message is complete: store it, then call [`Session::delivery_result`].
    End,
    /// Throw away the message started by the last `Begin`.
    Abort,
    /// Close the connection.
    Close,
}

#[derive(Debug)]
enum Phase {
    Command,
    AwaitingRecipient(String),
    Data(DataDecoder),
    AwaitingDelivery,
    AwaitingTls,
    Closed,
}

/// The sender and recipients collected since `MAIL`.
#[derive(Debug, Default)]
struct Transaction {
    sender: Option<String>,
    recipients: Vec<String>,
}

/// The protocol state of one connection.
#[derive(Debug)]
pub struct Session {
    config: Config,
    phase: Phase,
    input: Vec<u8>,
    steps: VecDeque<Step>,
    helo: Option<String>,
    transaction: Option<Transaction>,
    tls: bool,
    messages: usize,
    errors: usize,
    idle_commands: usize,
}

impl Session {
    /// A new connection; the first step is the greeting.
    #[must_use]
    pub fn new(config: Config) -> Self {
        let greeting = Reply::new(220, &format!("{} ESMTP", config.hostname));
        Self {
            config,
            phase: Phase::Command,
            input: Vec::new(),
            steps: VecDeque::from([Step::Send(greeting)]),
            helo: None,
            transaction: None,
            tls: false,
            messages: 0,
            errors: 0,
            idle_commands: 0,
        }
    }

    /// Adds received bytes. Read from the network only when `next_step` has returned `None`,
    /// which keeps the buffered input small.
    pub fn input(&mut self, bytes: &[u8]) {
        if !matches!(self.phase, Phase::AwaitingTls | Phase::Closed) {
            self.input.extend_from_slice(bytes);
        }
    }

    /// The next thing to do, or `None` when more input or an answer is needed.
    pub fn next_step(&mut self) -> Option<Step> {
        while self.steps.is_empty() && self.advance() {}
        self.steps.pop_front()
    }

    /// The answer to `CheckRecipient`: accept it, or refuse with the given reply.
    pub fn recipient_result(&mut self, outcome: Result<(), Reply>) {
        let Phase::AwaitingRecipient(address) = &self.phase else {
            return;
        };
        let address = address.clone();
        self.phase = Phase::Command;
        match outcome {
            Ok(()) => {
                if let Some(transaction) = &mut self.transaction {
                    transaction.recipients.push(address);
                    self.send(250, "2.1.5 recipient ok");
                }
            }
            Err(reply) => self.refuse_with(reply),
        }
    }

    /// The answer to `End`: `250` once the message is durably stored, otherwise why not.
    pub fn delivery_result(&mut self, reply: Reply) {
        if matches!(self.phase, Phase::AwaitingDelivery) {
            self.finish_message(reply);
        }
    }

    /// The TLS handshake succeeded. Nothing learned before it is trusted.
    pub fn tls_started(&mut self) {
        if matches!(self.phase, Phase::AwaitingTls) {
            self.phase = Phase::Command;
            self.tls = true;
            self.helo = None;
            self.transaction = None;
        }
    }

    /// Makes progress on the buffered input; false when nothing more can be done now.
    fn advance(&mut self) -> bool {
        match &mut self.phase {
            Phase::Command => self.advance_command(),
            Phase::Data(_) => self.advance_data(),
            _ => false,
        }
    }

    fn advance_command(&mut self) -> bool {
        match take_line(&mut self.input, LONGEST_COMMAND_LINE) {
            Line::Incomplete => return false,
            Line::Complete(line) => self.command(line),
            Line::TooLong => self.close(500, "5.5.2 line too long"),
            Line::BareNewline => self.close(500, "5.5.2 bare CR or LF is not allowed"),
        }
        true
    }

    fn advance_data(&mut self) -> bool {
        let Phase::Data(decoder) = &mut self.phase else {
            return false;
        };
        let mut data = Vec::new();
        let ended = decoder.decode(&mut self.input, &mut data);
        let problem = decoder.problem();
        let progressed = ended || !data.is_empty();
        if !data.is_empty() {
            self.steps.push_back(Step::Data(data));
        }
        if ended {
            self.end_of_data(problem);
        }
        progressed
    }

    fn end_of_data(&mut self, problem: Option<DataProblem>) {
        let Some(problem) = problem else {
            self.phase = Phase::AwaitingDelivery;
            self.steps.push_back(Step::End);
            return;
        };
        self.steps.push_back(Step::Abort);
        self.finish_message(match problem {
            DataProblem::BareNewline => Reply::new(554, "5.6.0 bare CR or LF in message"),
            DataProblem::LineTooLong => Reply::new(554, "5.6.0 line longer than 998 bytes"),
            DataProblem::TooLarge => Reply::new(552, "5.3.4 message too large"),
        });
    }

    fn finish_message(&mut self, reply: Reply) {
        self.phase = Phase::Command;
        self.transaction = None;
        self.messages += 1;
        if reply.code() == 250 {
            self.idle_commands = 0;
        }
        self.steps.push_back(Step::Send(reply));
    }

    fn command(&mut self, line: Vec<u8>) {
        match command::parse(line) {
            Ok(request) => self.request(request),
            Err(ParseError::UnknownCommand) => self.refuse(500, "5.5.2 unknown command"),
            Err(ParseError::InvalidSenderAddress) => self.refuse(501, "5.1.7 bad sender address"),
            Err(ParseError::InvalidRecipientAddress) => {
                self.refuse(501, "5.1.3 bad recipient address");
            }
            Err(ParseError::UnsupportedParameter { .. }) => {
                self.refuse(555, "5.5.4 unsupported parameter");
            }
            Err(_) => self.refuse(501, "5.5.4 syntax error"),
        }
    }

    fn request(&mut self, request: Request<String>) {
        if self.moves_no_mail(&request) {
            self.idle_commands += 1;
            if self.idle_commands > self.config.limits.idle_commands {
                return self.close(421, "4.7.0 too many commands without mail");
            }
        }
        match request {
            Request::Ehlo { host } => self.hello(host, true),
            Request::Helo { host } => self.hello(host, false),
            Request::Mail { from } => self.mail(&from),
            Request::Rcpt { to } => self.recipient(&to),
            Request::Data => self.data(),
            Request::StartTls => self.start_tls(),
            Request::Rset => {
                self.transaction = None;
                self.send(250, "2.0.0 reset");
            }
            Request::Noop { .. } => self.send(250, "2.0.0 ok"),
            Request::Quit => self.close(221, "2.0.0 bye"),
            Request::Vrfy { .. } => self.send(252, "2.5.2 will accept and try to deliver"),
            Request::Help { .. } => self.send(214, "2.0.0 see RFC 5321"),
            _ => self.refuse(502, "5.5.1 command not implemented"),
        }
    }

    fn moves_no_mail(&self, request: &Request<String>) -> bool {
        match request {
            Request::Noop { .. } | Request::Rset | Request::Vrfy { .. } | Request::Help { .. } => {
                true
            }
            // The first greeting is part of every delivery.
            Request::Ehlo { .. } | Request::Helo { .. } => self.helo.is_some(),
            _ => false,
        }
    }

    fn hello(&mut self, host: String, extended: bool) {
        if !command::is_plain(&host) {
            return self.refuse(501, "5.5.4 invalid host name");
        }
        self.helo = Some(host);
        self.transaction = None;
        let reply = if extended {
            Reply::multiline(250, &self.extensions())
        } else {
            Reply::new(250, &self.config.hostname)
        };
        self.steps.push_back(Step::Send(reply));
    }

    fn extensions(&self) -> Vec<String> {
        let mut lines = vec![
            self.config.hostname.clone(),
            "PIPELINING".to_owned(),
            format!("SIZE {}", self.config.limits.message_size),
            "8BITMIME".to_owned(),
            "ENHANCEDSTATUSCODES".to_owned(),
        ];
        if self.config.starttls && !self.tls {
            lines.push("STARTTLS".to_owned());
        }
        lines
    }

    fn mail(&mut self, from: &smtp_proto::MailFrom<String>) {
        if self.helo.is_none() {
            return self.refuse(503, "5.5.1 send HELO or EHLO first");
        }
        if self.transaction.is_some() {
            return self.refuse(503, "5.5.1 sender already given");
        }
        if self.messages >= self.config.limits.messages {
            return self.close(421, "4.7.0 too many messages on one connection");
        }
        if from.size > self.config.limits.message_size {
            return self.refuse(552, "5.3.4 message too large");
        }
        if !command::sender_parameters_supported(from) {
            return self.refuse(555, "5.5.4 unsupported parameter");
        }
        if !from.address.is_empty() && !command::is_address(&from.address) {
            return self.refuse(
                553,
                "5.1.7 address not accepted (ASCII without quoting only)",
            );
        }
        let sender = Some(from.address.clone()).filter(|address| !address.is_empty());
        self.transaction = Some(Transaction {
            sender,
            recipients: Vec::new(),
        });
        self.send(250, "2.1.0 sender ok");
    }

    fn recipient(&mut self, to: &smtp_proto::RcptTo<String>) {
        let Some(transaction) = &self.transaction else {
            return self.refuse(503, "5.5.1 send MAIL first");
        };
        if transaction.recipients.len() >= self.config.limits.recipients {
            // Not an error: the sender delivers the rest in another transaction (RFC 5321
            // 4.5.3.1.10), so it must not count towards closing the connection.
            return self.send(452, "4.5.3 too many recipients");
        }
        if !command::recipient_parameters_supported(to) {
            return self.refuse(555, "5.5.4 unsupported parameter");
        }
        if !command::is_address(&to.address) {
            return self.refuse(501, "5.1.3 bad recipient address");
        }
        self.phase = Phase::AwaitingRecipient(to.address.clone());
        self.steps
            .push_back(Step::CheckRecipient(to.address.clone()));
    }

    fn data(&mut self) {
        let Some(envelope) = self.envelope() else {
            return self.refuse(503, "5.5.1 need a sender and a recipient first");
        };
        self.phase = Phase::Data(DataDecoder::new(DataLimits {
            line: LONGEST_DATA_LINE,
            message: self.config.limits.message_size,
        }));
        self.send(354, "end with <CR><LF>.<CR><LF>");
        self.steps.push_back(Step::Begin(envelope));
    }

    fn envelope(&self) -> Option<Envelope> {
        let transaction = self.transaction.as_ref()?;
        if transaction.recipients.is_empty() {
            return None;
        }
        Some(Envelope {
            helo: self.helo.clone()?,
            sender: transaction.sender.clone(),
            recipients: transaction.recipients.clone(),
            tls: self.tls,
        })
    }

    fn start_tls(&mut self) {
        if !self.config.starttls || self.tls {
            return self.refuse(503, "5.5.1 TLS is not available");
        }
        // Anything sent after STARTTLS in the clear must not be read as if it came over TLS.
        self.input.clear();
        self.phase = Phase::AwaitingTls;
        self.send(220, "2.0.0 ready to start TLS");
        self.steps.push_back(Step::StartTls);
    }

    fn send(&mut self, code: u16, text: &str) {
        self.steps.push_back(Step::Send(Reply::new(code, text)));
    }

    fn refuse(&mut self, code: u16, text: &str) {
        self.refuse_with(Reply::new(code, text));
    }

    /// Sends a refusal and closes the connection of a client that collects too many.
    fn refuse_with(&mut self, reply: Reply) {
        self.steps.push_back(Step::Send(reply));
        self.errors += 1;
        if self.errors >= self.config.limits.errors {
            self.close(421, "4.7.0 too many errors");
        }
    }

    fn close(&mut self, code: u16, text: &str) {
        self.phase = Phase::Closed;
        self.input.clear();
        self.send(code, text);
        self.steps.push_back(Step::Close);
    }
}
