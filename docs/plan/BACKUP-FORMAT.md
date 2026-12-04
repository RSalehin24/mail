# Backup format (version 1)

The native backup (7.8, D-142, D-214) writes to one S3 bucket (Cloudflare R2). This file is the
specification; `tools/backup_reader.py` is an independent reader that follows it, so a backup can
be read without the server's code.

## Bucket layout

| Key | Content | Sealed |
|---|---|---|
| `config` | JSON, see below | no |
| `data/<id>` | one chunk of a file | yes, context `<id>` |
| `snapshots/<snapshot>` | JSON manifest | yes, context `snapshots/<snapshot>` |

`<snapshot>` is the Unix time of the database copy in 12 decimal digits (`001796342400`); key
order is time order. Other keys under `snapshots/` are ignored.

## `config`

```json
{"format":1,"memory_kib":65536,"passes":3,"lanes":1,"salt":"<32 hex>","check":"<hex>"}
```

- Keys: Argon2id (version 0x13) of the UTF-8 backup password with the salt, `memory_kib`,
  `passes`, `lanes`, output 64 bytes. Bytes 0 to 31 are the **sealing key**, bytes 32 to 63 the
  **naming key**. Readers accept only these costs, so a changed `config` cannot force a huge
  derivation.
- `check` is the bytes `mailadmin-backup` sealed with context `config`; opening it proves the
  password.
- The server writes `config` only into an empty bucket and never replaces it.

## Sealing

`seal(plain, context)` = 12-byte random nonce, then AES-256-GCM ciphertext with its 16-byte tag,
using the sealing key and the UTF-8 `context` as associated data. Opening with another context
fails.

## Chunks

Every file is split into chunks of 4 MiB (4,194,304 bytes); the last may be shorter, and an empty
file has one empty chunk. A chunk's id is the lower-case hex HMAC-SHA256 of its plain bytes with
the naming key. A reader must check that an opened chunk's HMAC equals its id.

## Manifest

```json
{"format":1,"id":"001796342400","cutoff":1796342400,"app_version":"0.0.1",
 "files":[{"path":"mailadmin.db","size":12345,"chunks":["<id>","..."]}],
 "missing":["mail/a@b/..."]}
```

- `files` holds `mailadmin.db` (an online SQLite copy), `keys` (the server's sealing key file,
  needed to open the database's sealed secrets and the deleted-mailbox archives), and every
  file the copied database refers to: `mail/<mailbox>/<file>`, `queue/<file>`,
  `archive/<record>.enc`.
- `path` is relative to the data directory and has only normal components (no `..`, no leading
  `/`). The joined chunks must be exactly `size` bytes.
- `missing` lists files the database referred to that were gone when read.

## Retention and checks

- Each run first applies retention, then uploads only chunks the bucket lacks, writes the
  manifest, reads it back with every database chunk and 32 random other chunks, and applies
  retention again when that check passed.
- Retention keeps the newest snapshot of each of the last 7 days in Asia/Dhaka (UTC+6), drops
  snapshots dated more than a day ahead, and deletes `data/` objects no kept manifest uses.
- The bucket is capped at 2 GiB.

## Restore

`mailadmin restore-backup --config FILE [--secrets FILE] [--snapshot ID] TARGET_DIR` restores the
newest snapshot not dated more than a day ahead (or the 12-digit `--snapshot`). It must run as
the owner of `TARGET_DIR`, which must be empty (a `.incoming/` left by a killed restore is
cleared). It writes every file into `TARGET_DIR/.incoming/` and prepares the store there: every
folder gets a new UIDVALIDITY, sessions go, and the dashboard is set back to not set up until the
owner runs `mailadmin bootstrap TARGET_DIR` and enrols again. Only then does everything move into
place, so a failed restore, or a store this program cannot open (a newer schema), leaves the
target empty.
