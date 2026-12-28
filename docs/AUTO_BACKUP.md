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

A failed or incomplete run is shown on the page and as a banner on every page for the GM. **Dismiss** on the banner hides it until a backup or check fails again (remembered on the server, so it is hidden on every device).

* **Incomplete:** some files could not be read. The snapshot is kept, and no old snapshot is removed until a run is complete again.
* **Integrity check failed:** the banner stays, and the check is repeated at every run, until one passes.
* **One world could not be copied:** the whole-server snapshot and the other worlds are still backed up; the run is reported as failed.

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
### Find on my network
For the three kinds below, press **Find on my network**, then **Use this** on a result: its address is filled in, you add the user and password.
For a Windows share, **List shares** (after user and password) shows the share names to choose from.

* **Network to search** is suggested from the address your browser uses to reach nd-world (open it by the NAS's IP address, such as
  `http://192.168.1.10:8087`, for the best suggestion). Change it if it is wrong. It looks like `192.168.1.0/24`; one search covers at most those 254 addresses.
* What is tried: SMB port 445; SFTP port 22; WebDAV ports 5005, 5006, 8080, 8081, 80, 443. Another port is not found; type the address yourself.
* "Possibly" means the machine asks for a password before saying what it is, or its HTTPS certificate is not trusted.
* Nothing signs in while searching. Only private addresses are ever contacted. **List shares** sends the typed password to that one machine.
* Names come from NetBIOS, mDNS and the network's DNS; a machine that answers none is listed by address. The form takes the **IP address**, so give the NAS
  a fixed one in your router.
* A result marked as **the machine nd-world runs on** is no protection against losing that machine (disk, theft, fire). This is recognised from the address you
  opened nd-world with and the container's own addresses, so it can be missed (another name, a reverse proxy on another computer).

**Docker network.** In the normal (bridge) network the announcements that machines make about themselves (mDNS) do not reach the container; the search
above still works, because it asks each address directly. To get the announcements too, run the container on the host's network
(`network_mode: host`, remove `ports:`; the app then listens on port 8000 of the NAS, or set `ND_GATEWAY_LISTEN`, for example `0.0.0.0:8087`;
in TrueNAS: the app's network setting **Host Network**). This is optional and gives the container the NAS's whole network. Windows' own announcement
(WS-Discovery) is not listened to; Windows PCs are found by the port search.

### What to fill in
* **Windows share (SMB):** share a folder; fill in the server name or IP, user, password; folder as `share/folder`.
* **SFTP:** enable SSH/SFTP; host, user, password or private key. Paste the server's host key line to have its identity checked (without it, it is not).
* **WebDAV:** enable WebDAV; address such as `http://nas.local:5005`, user, password. Plain `http` sends the password unprotected on the network.
* **A folder on the server:** a full path inside the container, e.g. `/backups`, mounted from another disk or a share
  (TrueNAS: add a host-path storage mounted at `/backups`). A folder on the same disk as `/data` does not survive that disk.

## Other services
Google Drive, Box and pCloud: `rclone authorize "drive"` / `"box"` / `"pcloud"` as for Dropbox. MEGA: e-mail and password (accounts with two-factor sign-in do not work).
Nextcloud: the WebDAV address `https://cloud.example/remote.php/dav/files/USER` and an app password. Anything else rclone supports: configure it on your computer,
paste the output of `rclone config show` for that remote. Settings that run programs, read files or use sign-ins of the server (`unix_socket`, `env_auth`, Kerberos, managed identity, profiles, SSH agent),
and wrapper remotes (crypt, union, alias, ...), are refused.

If you change a destination's address, host, port or user, type its password, key or token again: a saved one is never sent to a new address.
Do not put a user or password inside the address; they have their own fields.

## What is in a backup
| Snapshot (with "Everything") | Holds | Does not hold |
|---|---|---|
| Whole server | a consistent copy of the database (every world, accounts with password hashes, settings including AI keys), uploads, maps, map (Cartographer) projects | backup passphrase, destination passwords and tokens |
| One world | that world's rows and files | accounts, invite codes, share links, everything of other worlds |

Treat the destination and its passphrase as you treat the server itself. An unencrypted destination can be read by anyone who can reach it.

## More than one server at one destination
Each server's snapshots carry its own name (`nd-world-<16 characters>`, kept in `/data/auto_backup/instance`), and a server only ever removes its own.
The list shows which snapshots another server made; they can be restored like any other.

* A **copy of the data folder** (a test server) takes a new name by itself.
* A **clone of the whole disk** (a ZFS or virtual machine snapshot) cannot be told apart that way. As soon as one of the two finds a snapshot under its name
  that it did not make, it stops removing old ones and says so. Press **Use a new identity** on the clone. Until the other one has written once, neither can
  know: if the clone is only for testing, delete its destinations before it runs.
* Never removed by any server, so delete them yourself with `restic forget` when you no longer want them: snapshots made before servers had names
  (host `nd-world`), and those of a server that has a new name or was set up again.

## What each destination receives
Every destination has **What it receives**, so a small free cloud account can hold a smaller copy while a PC or NAS keeps everything.
Keep at least one scheduled destination on **Everything**; the page warns when none is.

| Choice | Included | Left out |
|---|---|---|
| Everything (the default) | database, maps, map projects, every file | nothing |
| Everything except video and audio | the database, maps, pictures, PDF and other documents, everything that is not video or audio | video (mp4, webm, mkv, mov, avi, ...), audio (mp3, ogg, wav, m4a, flac, opus, ...), and the session recordings (`uploads/live/`, `uploads/session_audio/`) |
| Database and text only | the database, map files, text and data files up to 10 MB (json, txt, md, csv, yaml, xml, html, css, js, subtitles) | **every picture**, video, audio, recording, PDF, office document, archive, font and any other type |

Files are judged by their ending, in any case. It applies to the whole-server and the per-world snapshots alike. The form shows how much each choice holds now
(before compression and before what restic saves by storing repeated data once). "Database and text only" runs are compressed harder
(`--compression max`), which made text about 7% smaller than the usual setting in a test; on pictures, video and audio it gains next to nothing.

* A reduced backup is marked **partial** in the destination's status, in the list of backups and on restore.
* Each choice is its own series of snapshots: after you change it, the earlier (complete) snapshots are **not** removed by the new, smaller ones. They stay and
  keep taking space; to free it, delete them yourself (`restic snapshots`, then `restic forget <id> --prune`) or add the destination again with another folder.
  A free account that is already full needs that before a smaller backup fits.
* **Restoring a partial backup** removes nothing and empties no link. Files this server still has (same name and size) are used; for a new world they are
  copied. Files it does not have stay missing and are counted. A full restore onto a new server from a reduced backup therefore lacks those files.
* An **import file** made from a partial backup holds the pictures that are on this server. For the others, importing keeps the picture an entry already has.

## Smaller backups without loss
* **Model files are never sent**: AI model files uploaded to be imported (`uploads/ollama_models/`) stay on the server and are left out of every automatic backup, the server's
  and each world's. A restore copies files over the server's own and removes none, so it leaves them where they are. The *Full Backup* download and the cold storage
  archive still hold them. Backups made before this change keep their copy until they expire.
* **Leave out previews that can be made again** (under *Schedule and retention*, on by default): the grid thumbnails (`_thumb`) and the 2,560 px copies
  (`_display`) that the app makes from a picture stay on the server but are not sent. Same quality, nothing is deleted. A file only counts as a preview when it
  is AVIF or WebP, no larger than such a preview is, and the picture it comes from is beside it. After a restore the thumbnails are made again (at start, or for
  a new world right after it is made); the large copies when a picture is first opened. A backup without them is not "partial".
  The first run after this changed reads the uploads again; only what is new is uploaded.
* **When it is backed up** and **Which old backups stay here** (per destination): follow *Schedule and retention*, or have their own. A destination set to
  *Off* is never backed up by the schedule ("Back up now" still sends to it), and one without "Include in scheduled backups" stays out whatever its schedule.
  Destinations due at the same hour share one run. Two destinations that use one folder share a repository, so the most generous of their numbers counts there.
* **Each world on its own, to this destination** (per destination): follow the switch under *Schedule and retention*, yes, or no. With "no", one world alone
  cannot be restored from there; the whole server can. World snapshots made earlier stay.
* **Smallest size** (per destination, off): restic's `--compression max`, and `--max-unused 0` when old snapshots are removed, so no unused data stays behind.
  Same quality, nothing extra is deleted; slower, and more upload and download at clean-up. Data already stored keeps the compression it was stored with.
* **Free space** is shown where the service says it (`rclone about`). A destination that holds nothing yet and has less free than the choice holds now gets a
  warning; the backup still runs, as compression may make it fit.

## Dividing a backup over two places
One destination can receive **Everything except video and audio**, another **Only video, audio and recordings**. Together they hold every file once; the database
and the list of what was left out are in both. To restore: **Restore the whole server** from the first, restart, then press **Add files from this backup** on a
whole-server backup at the second. It adds only the files the server does not have: nothing is overwritten, the database is not changed, and no restart is needed.
(Files you deleted since that backup come back.) Restoring the second as a whole server instead would replace the database. The page warns when a
"video and audio" destination has no partner and pictures are in no backup.

The originals a picture conversion moved aside (`uploads/_originals/`, see the Import page) are in whole-server backups until you remove them there. World
snapshots do not hold them.

## Restoring
**Show backups** on a destination, then:
* **Restore the whole server:** type the shown name. The snapshot is downloaded and checked, then applied at the next restart, like a Full Backup restore
  (uploads are merged over the current ones; the current database is kept next to it). Cancel before the restart on the Export & Backup page.
  If files cannot be copied at that start (disk full), the page says so and they are tried again at the next; the database is not replaced a second time.
* **Restore as a new world:** makes "Name (restored DATE)" beside the existing worlds. Nothing existing is changed. Accounts are matched by e-mail; nobody is made
  a member. It gets its own copies of the files, so deleting either world leaves the other whole. A picture that belongs to another world (uploaded there, or in
  its theme or session folders) is not part of this world's snapshot and is left empty in the new one; the whole-server snapshot has it.
  The result lists what was not carried over (for example AI chats and projects, history, map-project links).
* **Prepare import file:** the world's JSON export (entries and their pictures) to import into a world of your choice.
  **The import updates entries of that world that have the same name and kind.** To leave existing entries alone, restore as a new world.

**On a new server:** install the app, open the page, add the same destination, open *These backups were made by another server*, enter the old passphrase,
then restore the whole server. Without the page (server lost, only the backups): `restic -r <repository> snapshots` and `restic -r <repository> restore <id> --target out`
with the passphrase (for cloud remotes add `-o rclone.program=rclone` and use `rclone:<remote>:<folder>`). In such a manual restore the database is
in `.../auto_backup/stage/full/world.db` and the files in `.../auto_backup/stage/files/{uploads,maps,cartographer}`.

## Where the settings live
`/data/auto_backup/` (`config.json`, `rclone-<id>.conf`, readable by the app's user only). Not part of any snapshot, Full Backup, export or training bundle.
The `stage/` folder there holds the database copy made for the latest run (it needs free space about the size of the database) and, while a run lasts,
hard links to the files, taken right after that copy: a file deleted during the run is still backed up, and the links take no extra space. A folder on
another disk (map projects, if the accelerator folder is one) cannot be linked and is read where it is, so a file deleted during a run can be missing
from that run's snapshot.

## Archive for cold storage (7z)
On *Export & Backup*, **Archive for cold storage** makes a complete copy of the server as one `.7z` file or as parts (`.7z.001`, `.7z.002`, …) with
`SHA256SUMS.txt`, to keep somewhere else. It is not one of the automatic backups: it has no older versions, is made again in full each time, and contains accounts
(with password hashes) and AI keys. The database and text are compressed (LZMA2); pictures, sound, video, PDF and archives are stored as they are, each file on
its own, so that damage stays in one file. It is read back and compared with the server's files before it is offered, needs that much free disk space while it
is made, and stays on the server until you delete it. A password (optional) encrypts contents and names; the server does not keep it.

**Getting data back.** Put all parts in one folder and open `.7z.001` (or the single `.7z`) with 7-Zip or PeaZip. Unpack everything into a **new folder under
another name**, for example `/data/restore_unpack` (so that `/data/restore_unpack/world.db` and `/data/restore_unpack/manifest.json` exist). Only when the
unpacking has finished without errors, **rename** that folder to `/data/restore_staging` and restart the server. The start checks every file against the list
in `manifest.json` and the database itself before it changes anything; if something is missing or cut short, nothing is changed, the folder is kept and the
reason is shown on *Export & Backup* (and in `restore-refused.txt` in the folder). The current database is kept aside. For a small server (under 8 GB and
20,000 files) you can instead zip the unpacked contents (with `world.db` at the top of the zip) and upload it under *Restore a Full Backup*.
Symbolic links and unreadable folders are not in the archive; they are listed beside it.
