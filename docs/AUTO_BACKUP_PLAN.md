# Automatic backups (plan)

Off until the GM configures it. GM only everywhere. Code: `rust/nd-gateway/src/auto_backup/`.

## Design

- **Engine:** `restic` (deduplication, encryption, integrity check, retention), with `rclone` as the transport for every remote destination. Both are
  pinned, checksum-verified static binaries (`docker/fetch-backup-tools.sh`, used by the Dockerfile and by CI). They run as child processes with
  argument lists (never a shell), a cleared environment, lowered priority.
- **Secrets:** the repository passphrase is in `<data>/auto_backup/config.json`; destination credentials are in `<data>/auto_backup/rclone-<id>.conf`
  (both 0600). Neither is in the database, so database snapshots, Full Backup zips, world exports and the training bundle cannot contain them, and the
  backups themselves do not include that folder. Passwords never go on a command line, into a log or back to the browser. rclone rewrites its file when
  it renews an OAuth token, so the file is persistent.
- **Destinations:** local folder; SMB, SFTP, WebDAV, Nextcloud; Google Drive, OneDrive, Box, MEGA, pCloud, Dropbox; a pasted rclone config section.
  OAuth services: `rclone authorize` on the GM's own computer, token pasted into the page.
  Dropbox and Microsoft OneDrive are the two the owner uses: step-by-step instructions on the page; OneDrive's `drive_id` / `drive_type` are asked from
  Microsoft Graph with the pasted token (or entered by hand); renewed tokens stay in the destination's config file.
- **Whole instance:** a `VACUUM INTO` snapshot plus `manifest.json` in a stable staging folder, and the live `uploads/`, `maps/`, `cartographer/`
  folders read directly (no copy). Restic skips files whose size and time are unchanged and stores each piece of data once.
- **Each world:** a *world slice* (`world.db` holding only that world's rows, no accounts, invite codes or share tokens) plus hard links to the files
  that world uses. No timestamps inside, so an unchanged world adds nothing. The existing per-world export holds entities only, so it is **not** what is
  stored; it is generated from the slice when the GM asks to download an import file.
- **Restore:** whole instance → the existing staged restore (`restore_staging/`, typed confirmation, applied at the next start, cancel possible).
  A world → download the world import file, or import as a **new** world (ids remapped; anything not carried over is listed). Nothing is overwritten
  silently.
- **Schedule:** daily or weekly at a local hour; a run missed while the server was off happens at the next start. Retention keep N daily / weekly /
  monthly per group. `restic check` every N days. One job at a time. Failures show on the page and as a banner for the GM.
- **Encryption:** on by default with a generated passphrase, shown once, which the GM must confirm saving. Unencrypted is an explicit choice.

## Passes

1. Everything above (this branch).
2. Later: import the remaining world tables (AI projects and chats, Campaign Room, map events, Cartographer projects) into a new world; browse inside
   a snapshot and restore single files; e-mail or push notice on failure; bandwidth limit; restic key rotation.

## Risks

- A lost passphrase makes encrypted backups unreadable (warned, confirmation required).
- OneDrive needs `drive_id` / `drive_type` besides the token. Cloud services cannot be tested here (only local, WebDAV and SFTP servers on 127.0.0.1).
- SFTP does not check the server's host key unless the GM fills in the host key field.
- Id remapping in a world import: a reference that cannot be mapped is cleared, never pointed at another world's row.
- A backup folder on the same disk as the data does not survive that disk; a NAS or cloud destination is needed for that.
- Two nd-world instances must not share one destination folder (retention would mix).

## Tests

Real restic and rclone (CI installs the pinned versions and fails rather than skips without them): local, WebDAV and SFTP round trips; unchanged data
not stored again; deterministic staging; retention; wrong passphrase; missing repository not silently re-created; full restore staged and applied;
world download and import as new world; GM-only on every route; secrets absent from responses, logs, exports, bundle, Full Backup and snapshots;
pasted-config refusals; schedule arithmetic; one run at a time; browser test of the page.
