# Comparison harness: real Maddy versus the Rust server

Workstation only (D-145). Stage R0 delivers the skeleton; later stages compare against it.

| File | Purpose |
|---|---|
| `corpus.py` | Deterministic synthetic messages and envelopes (no production mail) |
| `replay.py HOST PORT OUT.json` | Sends the corpus and records the reply code of each SMTP command |
| `compare.py REFERENCE.json CANDIDATE.json` | Lists every difference; exit status 1 if any |
| `maddy_baseline.py OUT.json` | Starts the repository's real-Maddy fixture and records `baseline/maddy-baseline.json` |
| `test_harness.py` | Tests of the tools against a scripted SMTP server (`make rust-check`) |
| `expected-rust.json` | The replies 03-PROTOCOLS and 04-DOMAINS ask of the new server (R2 gate) |

The corpus against the built server: `cargo test -p mailadmin --test harness -- --ignored` (opt-in because the sender checks ask public DNS). Where it differs from Maddy on purpose: finer enhanced status codes, `550` (not `501`) for an unknown recipient, plus tags accepted, and the malformed multipart message is accepted.

## What the baseline shows, and its limits
- The fixture is the repository's patched Maddy 0.9.5 build with a test configuration. It is not the removed production configuration (0.9.6): it has no `delivery.` alias, no plus-tag rewrite and may differ in checks. Differences from it must be judged against 03-PROTOCOLS and 04-DOMAINS, not copied.
- A malformed multipart message is answered `554`, and afterwards Maddy answers every delivery with `554` ("database is locked"). The new server must not do that: it is a robustness case, not a behaviour to reproduce. The case is replayed last so it cannot hide other results.
- Only SMTP replies are recorded. Stored bytes and IMAP results are added in R2 and R3.
