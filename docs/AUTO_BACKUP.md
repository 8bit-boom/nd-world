# Automatic backups

**Tools → Export & Backup → Automatic backups** (`/export/auto-backup`, GM only). Off until you add a destination and set a schedule.

The image contains [restic](https://restic.net) (encryption, deduplication, retention, integrity check) and [rclone](https://rclone.org) (transport).
Each run stores only data that is not already at the destination, yet every snapshot restores on its own: you never need a chain of older backups.

## First set-up
1. **Make a passphrase** on the page, copy it somewhere outside the server (a password manager), tick the box and confirm. It is not shown again.
   Without it the backups cannot be restored if the server is lost.
2. **Add a destination** (below) and press **Test connection**.
3. Press **Back up now**, then **Show backups** to see that it is there.
4. Set **Schedule** (every day or week at an hour, server time) and how many daily / weekly / monthly backups to keep.

A failed run is shown on the page and as a banner on every page for the GM.

## Dropbox
1. On your own computer (not the server) download rclone from <https://rclone.org/downloads/> and unpack it.
2. Open a terminal (Windows: PowerShell) in that folder and run `rclone authorize "dropbox"` (PowerShell: `.\rclone authorize "dropbox"`).
3. A browser opens. Sign in to Dropbox and allow access.
4. The terminal prints a line that starts with `{` and ends with `}`. Copy that whole line.
5. On the page: kind **Dropbox**, a name, paste the line into **Token from rclone authorize**, save, **Test connection**.

## Microsoft OneDrive
1. Steps 1–4 as for Dropbox with `rclone authorize "onedrive"`.
2. On the page: kind **Microsoft OneDrive**, a name, paste the line, leave **Drive ID** and **Drive type** empty, save **within an hour**.
   The server asks Microsoft (`graph.microsoft.com/v1.0/me/drive`) which drive the token is for and fills both in.
3. If that fails, or for a SharePoint library: on your computer run `rclone config` (new remote, type `onedrive`), then `rclone config show`,
   and copy `drive_id` and `drive_type` into the two fields.

For both, rclone renews the token by itself and the server keeps the renewed one. If the service revokes access (password change, long unused), authorize again
and paste the new line into **Change**.

## A PC or NAS on your network
* **Windows share (SMB):** share a folder; fill in the server name or IP, user, password; folder as `share/folder`.
* **SFTP:** enable SSH/SFTP; host, user, password or private key. Paste the server's host key line to have its identity checked (without it, it is not).
* **WebDAV:** enable WebDAV; address such as `http://nas.local:5005`, user, password. Plain `http` sends the password unprotected on the network.
* **A folder on the server:** a full path inside the container, e.g. `/backups`, mounted from another disk or a share
  (TrueNAS: add a host-path storage mounted at `/backups`). A folder on the same disk as `/data` does not survive that disk.

## Other services
Google Drive, Box and pCloud: `rclone authorize "drive"` / `"box"` / `"pcloud"` as for Dropbox. MEGA: e-mail and password (accounts with two-factor sign-in do not work).
Nextcloud: the WebDAV address `https://cloud.example/remote.php/dav/files/USER` and an app password. Anything else rclone supports: configure it on your computer,
paste the output of `rclone config show` for that remote. Settings that run programs or read files on the server, and wrapper remotes (crypt, union, alias, ...), are refused.

## What is in a backup
| Snapshot | Holds | Does not hold |
|---|---|---|
| Whole server | a consistent copy of the database (every world, accounts with password hashes, settings including AI keys), uploads, maps, map (Cartographer) projects | backup passphrase, destination passwords and tokens |
| One world | that world's rows and files | accounts, invite codes, share links, everything of other worlds |

Treat the destination and its passphrase as you treat the server itself. An unencrypted destination can be read by anyone who can reach it.

## Restoring
**Show backups** on a destination, then:
* **Restore the whole server:** type the shown name. The snapshot is downloaded and checked, then applied at the next restart, like a Full Backup restore
  (uploads are merged over the current ones; the current database is kept next to it). Cancel before the restart on the Export & Backup page.
* **Restore as a new world:** makes "Name (restored DATE)" beside the existing worlds. Nothing existing is changed. Accounts are matched by e-mail; nobody is made
  a member. The result lists what was not carried over (for example AI chats and projects, history, map-project links).
* **Prepare import file:** the world's JSON export (entries and their pictures) to import into a world of your choice.

**On a new server:** install the app, open the page, add the same destination, open *These backups were made by another server*, enter the old passphrase,
then restore the whole server. Without the page (server lost, only the backups): `restic -r <repository> snapshots` and `restic -r <repository> restore <id> --target out`
with the passphrase (for cloud remotes add `-o rclone.program=rclone` and use `rclone:<remote>:<folder>`).

## Where the settings live
`/data/auto_backup/` (`config.json`, `rclone-<id>.conf`, readable by the app's user only). Not part of any snapshot, Full Backup, export or training bundle.
The `stage/` folder there holds the database copy made for the latest run (it needs free space about the size of the database).
