# Compression plan for nd-world

Research and implementation plan, 2026-12-26. Written against the working tree that already holds the per-destination
content choice (`rust/nd-gateway/src/auto_backup/content.rs`, meanwhile committed as `5df247c8`). Nothing in the repository was changed for this.

**The owner's rule, which decides everything below:** do not lower picture, audio or video quality and do not delete files, if possible. Whatever does
either must be off by default, chosen on purpose, and say so where it is chosen.

Marks: **[M]** measured for this plan. **[E]** estimate, with its basis. **[C]** read in the code. **[D]** official documentation.

---

## 1. The short answer

* **What is used today?** Not 7-Zip. restic compresses with **zstd** and then encrypts; rclone only carries the result. It is already on (`auto`).
* **Would 7-Zip make it smaller?** Not usefully. On pictures + video + audio: 7-Zip maximum 173.7 MB, restic 173.8 MB **[M]**. On the database
  7-Zip is about 30% smaller than restic's best, but that is a megabyte or so, and every backup would then be a complete new upload.
* **Is PAQ better?** Yes, on text, WAV, MP3 and JPEG; barely on video, AVIF, WebP and Opus. But 10 GB would take days to pack **and days to restore**, and tools made for one
  file type get most of the same gain in seconds. Neural compressors (also on the T10) risk archives that cannot be unpacked later. Details: 4.5-4.7.
* **Why did 9.9 GB stay 9.9 GB?** JPEG, WebP, AVIF, MP4, WebM, MP3 and Opus are compressed already. restic took 0.1% off pictures and 0.03% off
  video/audio **[M]**. The database shrinks by about 94% **[M]**, but it is a tiny part. That the 9.9 GB is mostly media is still an assumption:
  Pass 1 makes the app show it.
* **What can lossless methods still take off?** JPEG 22%, PNG about a third, WAV roughly a third to a half, plus the previews that the app can make again.
  Nothing useful for video, MP3, Opus, AVIF or lossy WebP.
* **So, honestly:** lossless compression alone will probably **not** bring 9.9 GB under 2 GB or 5 GB. Without losing quality, the ways that work are:
  a free tier it fits in, dividing the backup over several clouds, or keeping video/audio on a NAS/PC and the rest in the cloud.

### Free cloud sizes
From 2026 review sites, not the providers' own pages (not checked there). MEGA 20 GB; Google Drive up to 15 GB, shared with Gmail and Photos (one report
says 5 GB for new accounts without a phone number); pCloud 10 GB; Box 10 GB (one source); OneDrive 5 GB; Dropbox 2 GB.
Sources: [TechRepublic](https://www.techrepublic.com/article/news-best-free-cloud-storage-2026/), [Cloudwards](https://www.cloudwards.net/free-cloud-storage/),
[TechRadar](https://www.techradar.com/best/best-free-cloud-storage-service).

**9.9 GB already fits MEGA, and Google Drive if the mailbox is not full.** 10 GB tiers are too tight: history needs room to grow.

### Recommended set (all lossless, nothing deleted)
1. "What takes space" overview (Pass 1). It decides which of the rest are worth switching on.
2. Leave previews that the app can remake out of backups (B4).
3. Per destination: "each world separately" on/off (B5), and "Smallest size" (B2 + B6).
4. "Only video, audio and recordings" as a further content choice, so two free clouds together hold everything (B8).
5. Byte-exact JPEG packing inside backups (B9), if the overview shows many JPEGs.
6. New PNG pictures (AI pictures above all) stored as lossless WebP: same pixels, about a third smaller (M2).
7. Compressed JSON answers for phones (H2).

---

## 2. What was measured

4-core cloud machine shared with another build, so treat times as rough. `docs/HARDWARE.md` describes this server type as a Ryzen 5800X with 40 GB RAM and a Tesla T10, which is faster than the test machine. restic 0.20.0 and rclone 1.76.1,
the versions in `docker/fetch-backup-tools.sh`. Samples: the repository's own art and maps, a synthetic database made from the repository's Markdown,
generated video/audio. **No user data.**

### restic
| Data | Original | off | auto (today) | max | 7-Zip -mx9 |
|---|---|---|---|---|---|
| Synthetic database, 5 worlds, with entity history | 23.95 MB | 23.96 | 1.37 (0.77 s) | 1.27 (1.16 s) | 0.87 |
| Pictures (JPEG, WebP, PNG) | 59.89 MB | 59.90 | 59.83 (1.1 s) | 59.81 (1.6 s) | - |
| H.264 video + Opus audio | 113.99 MB | 114.00 | 113.97 (1.5 s) | 113.97 (1.7 s) | - |

* The two media sets together with 7-Zip: 173.67 MB. The text repeats itself (history), so a real database may shrink less than 94%.
* Adding the 5 per-world copies to the database snapshot: 1.37 -> **3.57 MB**. For a text-only destination they are more than half of it.
* 20 entities edited, next backup: +0.52 MB. Two identical 9.64 MB files: 9.64 MB stored once, so **exact duplicates already cost nothing in a backup**.
* Pack size 4 / 16 / 64 / 128 MB: 36 / 11 / 4 / 3 files, total size the same within 0.01%.

### Pictures
| Method | 8 race-art PNGs, 10.19 MB | 7 map JPEGs, 17.04 MB | Loss |
|---|---|---|---|
| PNG re-optimised | 92% | 438% | none |
| **WebP lossless** | **66%** | 309% | none (same pixels) |
| JPEG XL lossless | 60% | 83% | none |
| jpegoptim (lossless) | - | 93% | none |
| AVIF q90 (what uploads get today) | 15% | 80% | yes, mean PSNR 39-43 dB |
| WebP q90 | 12% | 72% | yes |
| AVIF q60 | 6% | 32% | yes, visible (about 35 dB) |

* **Lepton** (`lepton_jpeg`, a Rust crate by Microsoft), 16 repository JPEGs: 38.07 -> 29.62 MB = **78%**, every file byte for byte identical after unpacking,
  2.1 s to pack, 1.9 s to unpack. Measured with its Python binding 0.5.9.
* **Previews**, 31 pictures as AVIF q90, 33.7 MB: thumbnails +0.7 MB (2%), 2,560 px display copies +12.9 MB (**up to 38%**, only for large pictures that were opened).
  PIL's AVIF encoder, not the app's, so the ratio is approximate.
* WAV, synthetic tones + noise: FLAC 17%, zstd -19 40%. **Not representative**; real music as FLAC is commonly 50-70% of the WAV **[E]**.

### Web answers
| File | Plain | gzip 6 | brotli 5 | brotli 11 |
|---|---|---|---|---|
| feats.json | 1,008 KB | 187 KB (24 ms) | 168 KB (21 ms) | 144 KB (2 s) |
| races.json | 51 KB | 19.3 KB | 18.6 KB | 16.3 KB |
| base.html source | 35 KB | 10.6 KB | 10.0 KB | 8.9 KB |

### Docker image
Published layers add up to about 275 MB: ffmpeg/ffprobe 110, static files with maps 61, restic + rclone 44, Debian 30, gateway 29 **[M, registry manifest]**.

---

## 3. What the app already does [C]
* Backups: zstd `auto`; the content choice uses `--compression max` for "Database and text only"; the database is a compacted `VACUUM INTO` copy;
  only changes are sent.
* **Uploaded pictures are converted to AVIF at quality 90 by default and the uploaded file is then deleted.** That lowers quality, slightly, today.
  `settings.html` says "90% quality" but not that the original is deleted or that there is no undo.
* `convert_images` (Import page, "Convert All Images") re-encodes every picture of a world and deletes the originals. No undo.
* Video: opt-in AV1 for new uploads, the original is deleted. MKV/AVI and others are re-packed to MP4 without loss when possible, else re-encoded as H.264 CRF 19; either way only the first video and the first audio track are kept, and the uploaded file is deleted.
* AI pictures are kept as PNG (`ai/imagegen.rs::save_ai_image`): the best lossless target. Speech goes to Opus.
* The animated-picture setting is saved, but the Rust code never reads it: animated pictures are kept as uploaded. The Settings text says otherwise.
* Pages are gzipped; static files have brotli and gzip twins from the image build. **JSON answers are not compressed.**
* Zip exports deflate text and store media as it is: right as it is. Map tiles (WebP q82) are derived, and already not in backups.
* The database releases free pages daily (`startup.rs::db_upkeep`).

---

## 4. The options

"Setting" says whether the GM sees a switch. Effort: S = hours, M = a day or two, L = several days, for a person.

### 4.1 Backups, without loss
| # | Option, in plain words | Gain | Quality / data risk | NAS cost | Effort | Setting |
|---|---|---|---|---|---|---|
| B1 | **Leave compression on `auto`** (today). | 94% of the database, about 0% of media [M] | none | tiny | done | no |
| B2 | **restic `max`**: tries harder. | 7% of the database, 0.03% of pictures [M] | none | about 50% more CPU in the test | S | yes, inside "Smallest size" |
| B3 | **Compression off** for a fast NAS. | negative | none | saves almost nothing | S | no, not worth a switch |
| B4 | **Leave out previews that can be made again** (`_thumb`, `_display`). The live files stay. | 2% to about 28% of picture volume [E from M] | none: remade at start or when opened; first views after a restore are slower | less work | M | on, with a switch |
| B5 | **"Each world separately" per destination.** Today it is one switch for all. | 62% of a text-only destination [M, synthetic]; negligible beside media | none lost: every world is in the whole-server backup. Off means no single-world restore from there | less work | S | yes |
| B6 | **No leftovers**: after removing old snapshots, restic may leave up to 5% unused space [D]; allow 0. | up to 5% [D] | none | more download + upload at clean-up | S | yes, inside "Smallest size" |
| B7 | **Fewer old backups** (existing keep settings). | depends on churn | **deletes old backups** | - | done | exists; needs the hint |
| B8 | **Divide over clouds**: new choice "Only video, audio and recordings". Cloud A "Everything except video and audio" + cloud B = everything. | makes 9.9 GB fit e.g. 5 GB + 10 GB, depending on the split | none, but each part alone is partial | same | M | yes |
| B9 | **Byte-exact JPEG packing (Lepton)** inside the backup; restore gives the identical file. | 22% of JPEG volume [M] | none, each file is verified before use. A manual restic restore needs one extra unpack command | CPU once per picture; cache of about 78% of the JPEG volume | L | yes |
| B10 | **WAV as FLAC inside the backup**, turned back into the identical WAV. | 30-50% of WAV [E] | none if verified byte for byte | low | M | yes; only if there are WAVs |
| B11 | **Byte-exact PNG packing** (preflate + lossless WebP). | about 34% of PNG [E from the WebP result]; zstd alone gave only 12% [M, before overhead] | none if verified | medium-high | L | later: the ready-made part (`preflate-container`) is not on crates.io |
| B12 | **Bigger packs.** | 0% size, fewer files [M] | none | more temp space (64 MB packs: 384 MB with 5 connections [D]) | S | no; only if a cloud complains about file counts |
| B13 | **7-Zip / one solid archive.** | 0.1% of media, about 30% of the database against `max` [M] | loses incremental upload; one damaged file can lose everything | high, full upload every time | M | not for automatic backups; as a manual archive see Pass 9 |
| B14 | **rclone `compress`.** | none: it would see encrypted data | rclone itself: "experimental ... data may be lost" [D] | - | - | no; wrapper remotes stay refused |
| B15 | **A larger free tier, or a NAS/PC for the media.** | the whole problem | none | none | none | advice in the page |
| B16 | **Room check** before a run (`rclone about`), so a full cloud is noticed early. | no bytes; avoids failed uploads | none | none | S | no, shown |

### 4.2 The media itself, without loss
| # | Option | Gain | Risk | NAS cost | Effort | Setting |
|---|---|---|---|---|---|---|
| M1 | **Keep uploads exactly as they are.** Exists as "Don't convert". | negative: files stay larger | none | none | done | recommended default for new installs, together with M2 |
| M2 | **New PNGs as lossless WebP** (uploads + AI pictures). Same pixels; JPEG and others stay as uploaded. | 34% of a PNG [M] | same pixels. The container changes: the download is .webp. PNGs with embedded text (AI prompts), colour profile, 16 bit or animation stay PNG | about 0.4 s per picture [M] | M | yes |
| M3 | **Existing PNGs to lossless WebP**, previewed, originals kept until the GM removes them, undo. | 34% [M]; negative until the originals go | none while originals are kept | once | L | a tool, off |
| M4 | **JPEG XL.** | 40% PNG, 17% JPEG [M] | browser support is incomplete, so not for live files | - | - | no |
| M5 | **Re-optimise PNG / JPEG in place.** | 7-8% [M] | same picture, but replaces files | medium | M | no: M2 and B9 give more |
| M6 | **WAV uploads as FLAC.** | 30-50% [E] | same sound; the file type changes | low | S | later, if WAVs exist |
| M7 | **Exact duplicates: show them.** | live disk only; in backups they cost nothing already [M] | none, a list. No hard links: some paths write into an existing file, which would change both copies | reads files of equal size once | S | report |
| M8 | **Unused files: show them.** | unknown | none, a list; a link in free text can be missed, so never delete automatically | low | M | report |
| M9 | **Video.** | 0%: there is no lossless way to make H.264 / AV1 smaller | - | - | - | say so |

### 4.3 Lossy or destructive: off, hinted, not recommended
| # | Option | Gain | What is lost |
|---|---|---|---|
| L1 | AVIF / WebP q90 for new uploads (**today's default**) | 85% on PNG art, 20% on JPEG [M] | a little detail, for good; the uploaded file is deleted |
| L2 | Convert all pictures of a world (exists) | the same | the same, for every picture |
| L3 | AVIF q60-80 | 68% on JPEG at q60 [M] | visible detail |
| L4 | Music/audio to Opus 96-128 kbit/s | WAV about 90%; from MP3 often half or less [E from bit rates] | sound data; a second loss when the source is MP3 |
| L5 | Video to AV1 (exists for new uploads) | often 30-50% [E, commonly reported; not measured] | detail; hours of CPU per clip on a NAS |
| L6 | Reduced copies in the backup only, originals stay live | large | if the server dies, the originals are gone: a backup that is not a backup. **Do not build.** |
| L7 | Delete session recordings after transcription (a delete action exists) | all of `uploads/live` | the sound; only text remains |
| L8 | Delete duplicates or unused files automatically | unknown | files. **Do not build.** |

### 4.4 The rest of nd-world
| # | Area | Finding | Do it? |
|---|---|---|---|
| H1 | Static files | Done: brotli 11 + gzip, cached for a year. | nothing |
| H2 | **JSON and other text answers** | Not compressed. 1 MB -> 168-187 KB, 51 -> 19 KB [M]. Felt on a phone away from home; little on Wi-Fi. | **yes**, no setting |
| H3 | Pages in brotli instead of gzip | 6% smaller [M] | together with H2, small |
| H4 | Pictures, audio, video over HTTP | compressed already; compressing again wastes CPU and breaks seeking | no |
| H5 | Live streams (SSE) | compression would hold messages back | never |
| H6 | Map tiles | WebP already, derived, not in backups | nothing |
| H7 | Database `VACUUM` | done automatically | nothing |
| H8 | Compressing entity history inside the database | would shrink the live file; the backup already squeezes it. Costs search and complexity | only if Pass 1 shows a database above about 1 GB |
| H9 | TrueNAS dataset compression (LZ4 / ZSTD) | outside the app and lossless; helps the database file, not media. Does not shrink cloud backups | one sentence in the docs |
| H10 | Logs | container output, rotated by Docker / TrueNAS | nothing |
| H11 | Exports and Full Backup zip | text deflated, media stored | nothing |
| H12 | Database copies on the server (`pre-upgrade/`, three; `ND_BACKUP_DIR`) | live disk only, not sent by automatic backups. Kept plain so they can be put back directly | show their size, leave them |
| H13 | Docker image | ffmpeg is 40% of the download. zstd layers perhaps 10-20% smaller [E], needs a newer Docker | not now: no user benefit beyond updates |

### 4.5 PAQ, 7-Zip and the other PeaZip formats

**Is PAQ better at compression? Yes on text, sound and JPEG, and only slightly on video and finished web pictures. It costs days, and a restore costs the same days.**

Measured on small real samples (0.5-2.1 MB each). Size after compression in % of the original, smaller is better. Every result was unpacked and compared: all identical.
Sound clips are from ESC-50, the H.264 and MP3 files from public test files, the rest from the repository.

| Tool | Database | WAV | MP3 | Opus | JPEG | PNG | WebP | AVIF | H.264 | AV1 | Pack / unpack KB/s | Memory |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| gzip -9 | 9.0 | 67.0 | 96.5 | 99.5 | 98.8 | 99.7 | 98.6 | 99.0 | 89.9 | 99.9 | 28,000 / fast | 3 MB |
| bzip2 -9 | 7.8 | 60.7 | 97.1 | 99.9 | 98.9 | 100.1 | 99.0 | 99.4 | 90.1 | 100.1 | 9,200 / 17,000 | 7 MB |
| zstd -3 | 4.7 | 66.9 | 97.3 | 100.0 | 99.1 | 99.8 | 99.2 | 99.3 | 91.0 | 100.0 | very fast | 9 MB |
| zstd -22 ultra | 4.2 | 65.4 | 96.1 | 99.5 | 98.7 | 99.6 | 98.5 | 98.9 | 88.8 | 99.8 | 5,700 / very fast | 74 MB |
| Brotli 11 | 3.8 | 57.9 | 95.6 | 99.4 | 97.9 | 100.0 | 98.2 | 98.9 | 87.3 | 99.5 | 525 / fast | 48 MB |
| xz -9e | 4.0 | 62.4 | 96.7 | 99.9 | 98.9 | 99.7 | 98.7 | 99.3 | 88.0 | 100.0 | 3,700 / 43,000 | 86 MB |
| 7z -mx9 (LZMA2) | 4.1 | 62.3 | 96.7 | 99.9 | 98.9 | 99.7 | 98.6 | 99.2 | 88.1 | 100.0 | 5,700 / 47,000 | 33 MB |
| 7z PPMd | 4.4 | 62.3 | 97.5 | 102.4 | 99.4 | 100.8 | 101.0 | 101.3 | 89.0 | 101.7 | 3,600 / 3,000 | 39 MB |
| bsc -e2 (same family as BCM) | 4.4 | 59.4 | 95.7 | 99.6 | 98.3 | 99.5 | 98.8 | 99.2 | 87.8 | 99.7 | 8,500 / 6,700 | 15 MB |
| paq9a (light PAQ, stand-in for LPAQ) | 3.5 | 56.3 | 95.2 | 99.4 | 96.9 | 99.2 | 98.1 | 99.0 | 85.7 | 99.7 | 890 / 830 | 42 MB |
| ZPAQ -m1 | 5.7 | 72.4 | 100.1 | 100.3 | 100.1 | 100.1 | 100.1 | 100.1 | 92.6 | 100.1 | 59,000 / fast | 15 MB |
| ZPAQ -m3 | 6.1 | 59.5 | 97.4 | 100.3 | 99.1 | 100.1 | 98.8 | 100.1 | 87.5 | 100.1 | 8,400 / 12,600 | 17 MB |
| **ZPAQ -m5** | 3.4 | 54.0 | 95.2 | 99.5 | 97.0 | 99.2 | 98.2 | 99.0 | 85.5 | 99.5 | **277 / 275** | 132 MB |
| **paq8px v218 -8** | **2.7** | **40.1** | **89.8** | 99.0 | **85.1** | 98.8 | 97.7 | 98.7 | **83.4** | 99.0 | **4.8 / 4.7** | 2.8 GB |
| *Special lossless tool for that type* | - | *FLAC 45.1* | *-* | - | *JPEG XL 83.2* | *WebP 58 / JPEG XL 53* | - | - | *none* | - | *seconds* | *small* |

* **A tool made for the file type beats or nearly matches PAQ in seconds**: JPEG XL is smaller than paq8px on the same JPEGs, lossless WebP far smaller on the two PNGs in the sample, FLAC is 5 points
  behind on WAV. Lepton gave 78% on a larger set of JPEGs. This is why Passes 4, 5 and 7 use such tools and not PAQ.
* On a larger, 24 MB database with a lot of history ZPAQ's own deduplication helps: -m1 1.24 MB (0.4 s), -m3 0.94 MB (3 s), -m5 0.69 MB (48 s to pack, 47 s to unpack, 494 MB of memory). restic: 1.27-1.37 MB.
* The H.264 sample is an old file with some slack in it; the generated video of section 2 shrank 0.03%. Expect modern video near the bottom of that range.
* paq8px ran three at a time on a busy machine, so its speed is pessimistic, perhaps by half. The timing of the very fast tools is too short to be exact.
* First runs of bsc and paq9a failed because of wrong commands of mine; the table has the repeated runs.
* **Not obtained:** LPAQ, BCM, BALZ/QUAD and FreeArc (PeaZip's binaries could not be downloaded here, their sources were not reachable, FreeArc needs an old Haskell compiler). FreeArc's
  own source tree shows LZMA, PPMd, GRZip, REP and TTA-type methods: the same class as 7-Zip, not as PAQ **[C]**. bsc and paq9a stand in for the others; they are relatives, not the same programs.

#### 10 GB, estimated
`docs/HARDWARE.md` describes this kind of server: Ryzen 5800X (8 cores), 40 GB RAM, Tesla T10. One core of it is perhaps 1.5-2 times this test machine's.

| Tool | Pack 10 GB, one core here | 5800X, all 8 cores [E] | Restore |
|---|---|---|---|
| restic (today) | minutes; the network is slower | minutes | minutes + download |
| 7z / xz | 30-45 min | under 30 min | minutes |
| ZPAQ -m5 | 10 hours | 1-1.5 hours, about 4-8 GB of memory | the same again |
| paq8px -8 | 25 days | 2-4 days, 8 files at once, 22 GB of memory | **the same again** |

**What it buys for mostly-media data:** 7-Zip and restic are equal within about 1%. ZPAQ -m5 perhaps 1-3% (0.1-0.3 GB of 10 GB). paq8px perhaps 2-8%, depending on how much is JPEG, MP3 or WAV;
almost all of that comes from the type-specific tools too. None of it reaches a 2 or 5 GB tier.

#### Fitness as a backup tool
| Tool | Only-new-data | Damage | Upkeep and safety | Licence | Fits nd-world? |
|---|---|---|---|---|---|
| restic | yes; keeps and removes versions | a bad pack loses its own pieces; `check` finds it | active, wide use | BSD-2 | yes, today |
| paq8px | **no**: a small change means days again | one stream: everything after the damage is lost | active, but its README says "impractical for production use or long-term storage"; each version has its own file ending, so the same version must be kept | GPL | no |
| LPAQ / paq9a | no | same | dormant, single-file programs | GPL | no |
| **ZPAQ** | **yes**: versions are added to the archive. 20 edited entities added 0.29 MB (restic 0.52 MB) | in my one test, 1 KB overwritten in the middle made **all 4 files unreadable** (zpaq 7.15) | original last changed 2016, but the format carries its own unpacking program, so old archives stay readable. `zpaqfranz` is an active fork | public domain; zpaqfranz MIT | possible as an external program; for cold storage only |
| 7z | no real versions | same damage: 1 of 4 files survived | active; a Rust reader is in the app, its writer is in the same crate | LGPL; the Rust crate `sevenz-rust2` is Apache-2.0 | yes, for a manual archive |
| xz, zstd, Brotli, bzip2, gzip | no, single stream | depends on blocks | active | permissive | zstd is inside restic |
| BCM, BALZ, QUAD | no | one stream | small one-person projects | see each | no |
| FreeArc | not tested | not tested | only sources from about 2010 found | not checked | **no**: do not trust new backups to it |

ZPAQ instead of restic is still wrong for clouds: it never removes old versions, it has no upload of its own, and a single archive must be sent again in full
(numbered parts, `arc??`, avoid that). It would also mean new restore code for a tool with less testing.

#### PeaZip entries that are not better compression
* **TAR**: puts files together, no compression. **WIM**: Microsoft's disk-image container; its LZX/LZMS are no better than 7z.
* **PEA**: PeaZip's own container (encryption and checks around ordinary Deflate). Only PeaZip-family tools read it.
* **Split**: cuts a file into parts. Useful for a manual archive (per-file limits, several clouds). Backups do not need it: restic already stores pieces of about 16 MB.
* **Self-extracting 7Z / ARC**: the archive plus a Windows program; bigger, and mail and cloud scanners dislike it. **UPX**: shrinks programs, not data.
* **ZIP**: what Full Backup already is.

### 4.6 Neural compressors, and the T10

**No. They are for research on text, not for keeping a family's or a group's only copy.**

What the two pasted sources really say:
* **"bits/base" is not about DNA only.** The [NNLCB](https://github.com/fahaihi/NNLCB) README lists 28 data sets: by size 29% genome, 25% text, 17% images, 14% audio, 15% mixed. A "base" there is a byte
  (4.183 bits = 47.7% saved, and 4.183/8 is 52.3%). But the audio is WAV-type data and most of the picture sets are raw pixels, so it says **little about JPEG, AVIF, MP3 or video**. No video at all.
* On it, NNCP needs 13% less space than BSC (4.18 against 4.83), and 2,600 times the time.
* Speeds worked out from its hours and data sizes, on a server with four **RTX 4090**: NNCP 2.6 KB/s, DZip 7 / 17, PAC 33 / 21, TRACE 36 / 19 (pack / unpack). 10 GB would take PAC 84 hours in and **131 hours out**; NNCP 44 days each way.
  This is lower than the 71 KB/s quoted for PAC (that is its authors' figure; a 2026 paper measured 34-40 KB/s on an RTX 4060 Ti).
* **CMIX "1.19"** looks like a mix-up: in the [Large Text Compression Benchmark](https://mattmahoney.net/dc/text.html) enwik8 is 14.62 MB for CMIX v21 = **1.17** and 14.92 MB for NNCP v3.2 = 1.19 bits per byte.
  CMIX used 31 GB of memory and about 1.6 KB/s there: 10 GB = 72 days. Its README recommends 32 GB and warns that a fast build can be **incompatible between computers**.
* **FineZip 1.024** is for the first **10 MB** of enwik8, not all of it ([paper](https://arxiv.org/abs/2409.17141)), and takes 250 minutes for them, about 0.7 KB/s. It works on text only and needs the 8-billion-parameter model to unpack.
* **ZPAQ -5 as the pick without a GPU**: fair among strong general tools; measured above. For this data 7-Zip is nearly as small and 20 times faster.

(The benchmark page and papers were read through search extracts, because those sites are blocked from here. NNLCB, CMIX and paq8px READMEs were read directly.)

**The T10** (Turing TU102, 16 GB, 3,584 cores, CUDA capability 7.5; TechPowerUp and other listings, no NVIDIA data sheet found):
* **NNCP's current GPU version needs Ampere, Ada or Hopper** (its readme). The T10 is older, so that version is not expected to run on it (not tried).
* PAC, TRACE and DZip are PyTorch code of 2020-2023. An RTX 4090 has 4.6 times the cores at a higher clock; the T10 would be roughly 4-8 times slower: PAC about 4-8 KB/s, 10 GB in **2-4 weeks**, and longer to restore **[E]**.
  All that time the card is not free for the chat model and transcription, and the T10 is a passive card that needs airflow.
* **Its video encoder** does H.264 / HEVC, no AV1 (also in `docs/HARDWARE.md`). A *lossless* re-encode of finished video makes it **larger**: a 0.64 MB clip became 4.0 MB (H.264 lossless) and 7.1 MB (HEVC lossless) **[M, on the CPU;
  the encoder chip follows the same rule]**. Any smaller result would be lower quality.
* GPU versions of ordinary compressors are faster, not smaller. Speed is not the problem here.
* Whether the container can reach the card is unknown. The app and its ffmpeg are static CPU builds, and these compressors would bring Python, PyTorch and CUDA, which breaks the Rust-only rule.

**The real danger is the restore.** Such a file can only be unpacked when the model computes *exactly* the same numbers again. PyTorch states that "completely reproducible results are not guaranteed across PyTorch releases, individual
commits, or different platforms". NNCP's library promises the same results on the same system, and across machines for its **CPU** version only. A new card, driver or PyTorch version can therefore make the archive unreadable, and nothing warns
beforehand. The same holds for a manual archive on the owner's PC. **Not an option in the app, and not recommended by hand.**

### 4.7 What follows for the options
| # | Option, in plain words | Gain | Risk | Cost | Setting |
|---|---|---|---|---|---|
| A1 | **Archive for cold storage: 7z** (new, Pass 9). A button makes one `.7z` of the whole server, in parts of a chosen size, for a disk in a drawer or several clouds. PeaZip and 7-Zip open it. | about restic's size | none to live files. Damage to one part can cost several files: keep two copies | minutes to half an hour; free disk space for the archive | manual, off |
| A2 | **Cold storage, strongest: ZPAQ -m5** (Pass 9b, only if wanted). | perhaps 1-3% below 7z | slow restore (an hour or more); needs a ZPAQ program; very sensitive to damage | 1-1.5 h of all cores [E] | manual, off |
| A3 | **By hand on the PC, today.** Download Full Backup, **unpack the zip first**, then use PeaZip with 7Z or ZPAQ. Test the archive before deleting anything. | as A1 / A2 | the GM's own care | none for the server | advice in the docs |
| A4 | paq8px, LPAQ, BCM, BALZ/QUAD, FreeArc, PEA, WIM in the app | 0-8% | see above | up to days | no |
| A5 | CMIX, NNCP, PAC, TRACE, DZip, FineZip | text only | **may not unpack later** | weeks | no |
| A6 | **MP3 packing** inside backups with a dedicated tool, as Lepton does for JPEG (packMP3 exists). paq8px shows there is about 10% in MP3. | about 10% of MP3 [M, paq8px] | none if verified | unknown | idea only: packMP3 was not tested (that run was not permitted here), it is C++, and no Rust version was found |

Effect on the passes: **Passes 1-6 and 8 do not change.** Pass 4 keeps Lepton and Pass 7a keeps FLAC: they give what PAQ gives, in seconds. New: Pass 9.

---

## 5. Rules for the implementation
1. Rust only. Tests for every new route and behaviour. Never the owner's data.
2. Live files are read, never changed, by anything in the backup passes. All packing happens in `/data/auto_backup/`.
3. Every packed file is unpacked again and its SHA-256 compared **before** it may be used. Any doubt, error or panic: the original goes into the backup.
4. Old snapshots restore as before; new manifest keys are optional when read.
5. **Hint rule (acceptance criterion for every pass).** Any control that lowers quality or deletes something:
   * is off by default for a new install;
   * has a visible text next to it, not a tooltip and not only in the docs, before it is saved or started, saying **what** gets lower quality or is deleted
     and **whether it can be undone**;
   * uses the `ab-warn` style (or the page's equivalent) and is linked with `aria-describedby`;
   * has a test that the page contains the text. A one-shot action also asks for confirmation with the number of files.
   Lossless options say "Same quality, nothing is deleted." so the difference can be seen.

### Hint texts (use these words)
| Where | Text |
|---|---|
| Upload format AVIF / WebP | "Lowers quality: new pictures are saved at 90% quality and the uploaded file is deleted. This cannot be undone. Pictures already here are not changed." |
| Upload format "Don't convert" | "Same quality: the uploaded file is kept exactly as it is." |
| Upload format "Lossless" | "Same quality: PNG pictures are saved as lossless WebP, the pixels stay identical. Other pictures are kept as uploaded." |
| Convert All Images | "Lowers quality: every picture of this world is saved again at the chosen quality. The originals are kept until you remove them, so you can undo this." (Until Pass 8: "...and the originals are deleted. This cannot be undone.") |
| Video AV1 | "Lowers quality: new videos are re-encoded and the uploaded file is deleted. This cannot be undone. Videos already here are not changed." |
| Keep daily / weekly / monthly | "Backups older than this are deleted from the destination. This cannot be undone." |
| Delete recordings | "Deletes the sound recordings of this session. The text stays. This cannot be undone." |
| Remove kept originals | "Deletes the original pictures (N files, SIZE). After this the conversion cannot be undone." |
| Leave out previews | "Same quality, nothing is deleted. Small previews are made again after a restore." |
| Smallest size | "Same quality, nothing extra is deleted. Slower, and uses more upload and download when old backups are cleaned up." |
| Pack JPEG | "Same quality: restored pictures are identical to the originals. Uses extra disk space on this server (about SIZE). The next backup sends all JPEG pictures again, so the destination needs more room until old backups expire." |
| Only video and audio | "Partial. Holds the database, video, audio and recordings, but no pictures or documents. Use it together with a destination that receives everything except video and audio." |

---

## 6. Passes

The content choice is committed (`5df247c8`). Build and test as in `CLAUDE.md`; one commit per pass; update `docs/AUTO_BACKUP.md` and `docs/FORK_STATUS.md` in each.
Restic tests need `ND_REQUIRE_BACKUP_TOOLS` and the binaries from `docker/fetch-backup-tools.sh`.
Pass 4 and the optional passes 7 are gated on what Pass 1 shows the owner.

### Pass 1 - What takes space, and honest hints
**Files:** new `src/space.rs` (route `GET /api/space`, GM only); `lib.rs`; `auto_backup/content.rs` (reuse `files`, the type lists); `templates/export_hub.html` or a
section in `auto_backup.html`; new `static/js/space.js`; `settings.html`, `import.html`, `video_library.html`, `auto_backup.html`, and the page with the
recording delete button (hints). Tests: new `tests/space.rs`, `tests/space.js`.

**Do:**
1. Walk uploads, maps, cartographer; sizes and counts by type (video, audio, recordings, JPEG, PNG, AVIF/WebP/GIF, documents, previews, other), database size, and
   sizes of `pre-upgrade/` and `map_tiles/` marked "not in backups". The 20 largest files.
2. "Could be saved without losing quality": JPEG x 22%, PNG x 34%, previews in full. Call it an estimate. WAV: volume only, no promised figure.
3. Exact duplicates: group by size, hash only equal sizes (streamed, one thread, on demand). List, no delete button. Say "duplicates already take no extra space in
   automatic backups".
4. Unused files: a separate button. Reuse the reference finding of `auto_backup/stage.rs` (`names_in`, `all_text`) and the map JSON files. Title "No reference found",
   with "This can be wrong; nothing is deleted here."
5. A line with each content choice's size (the existing estimate) and "without loss, video cannot be made smaller".
6. Put in the hint texts above for everything that exists today. Correct the animated-picture text in Settings: the server keeps animated pictures as uploaded.
   Leave the stored value alone.

**Accept:** players get 403; a fixture tree gives the exact sums; duplicates found and nothing on disk changed (tree hash before = after); a page test for each hint; the
scan runs off the request threads, one at a time; usable at 360 px width.

### Pass 2 - Smaller backups without loss
**Files:** `auto_backup/{content,stage,job,settings,mod,restore,world_import,engine}.rs`, `auto_backup.html`, `static/js/auto-backup.js`, `tests/auto_backup.rs`, `tests/auto_backup.js`.

**Do:**
1. **Previews left out** (`skip_previews`, default true; an old config without the key counts as true). `content::is_preview(path, siblings)`: the stem ends in `_thumb` or `_display`,
   the extension is avif/webp, **and** a convertible original with that stem is in the same folder. Otherwise it is kept. Apply in `filtered_tree`; "Everything" must then
   also use a staged tree when this is on. Previews are **not** "omitted" (that means partial): put `previews_left_out: N` in the manifest.
   After "Restore as a new world", make thumbnails for the placed files on a background thread (`imaging`); a full restore is covered by `warm_thumbnails` at start.
2. **Each world separately, per destination** (`worlds: Option<bool>`; `None` follows the existing global switch, so nothing changes on update).
   Hint when off: "One world alone cannot be restored from here; the whole server can."
3. **Smallest size** (`tight: bool`, default false): `--compression max` for backup, and for `forget --prune` also `--compression max --max-unused 0`. "Database and text only"
   keeps its `max`. Say in the docs: data already stored keeps its old compression level [D].
4. **Room**: after connecting, `rclone about nd: --json` (30 s; unsupported or failed = silently unknown). Show "free there". Compare with the estimate only while the
   destination has no snapshot yet; warn, never block.

**Accept:** a snapshot lists no previews but does list `x_thumb.webp` whose original is missing; the live tree is byte-identical after a run; full and world restores succeed and thumbnails
appear; an old `config.json` loads with the same behaviour apart from the previews; `tight` passes the flags and the repository passes `restic check`; with `worlds` off for one destination,
another still gets world snapshots and old ones stay.

### Pass 3 - Divide a backup over clouds
**Files:** as Pass 2, plus docs.

**Do:**
1. `Content::Av` (key `av`), `keeps` = exactly what `NoAv` leaves out. Test the property: for every path, `NoAv` keeps it XOR `Av` keeps it. The database and manifest stay in every snapshot.
   Tag suffix `.av` through the existing `tag`/`of_tag`.
2. **Add files from a backup**: a restore that only adds files. Unpack to scratch, then put `uploads`, `maps`, `cartographer` files in place **only where none exists**
   (create-new or hard link, never overwrite). No database change, no restart. The result says how many were added and how many were there already. Offer it for every full snapshot.
   Without it, restoring part B would replace the database restored from part A.
3. The page explains the pair. If a destination has `av` and none has `no_av` or `all`, warn that pictures are in no backup.

**Accept:** two folders, one `no_av`, one `av`; empty server; restore A, restart, add files from B: file tree and database equal the original; an existing different file is not
overwritten; unknown keys are still refused.

### Pass 4 - Byte-exact JPEG packing in backups (gate: JPEGs above about 500 MB)
**Files:** new `auto_backup/pack.rs`; `content.rs`/`stage.rs` (apply while building the staged tree), `restore.rs`, `settings.rs`, `mod.rs`, page + JS, `main.rs`, `Cargo.toml`; new `tests/auto_backup_pack.rs`.

**Dependency:** `lepton_jpeg = "=0.5.8"` (needs Rust 1.89; 0.5.9 needs 1.99.1, newer than the 1.97 here). Apache-2.0. Check the API in that version's docs; confirm the 22% again with it.

**Format:** `a/b.jpg` becomes `a/b.jpg.ndlep`. Manifest: `"format": 2` and `"packed": {"uploads/a/b.jpg": {"codec": "lepton", "size": N, "sha256": "..."}}`. Snapshots without packed files keep format 1.
If the packed name already exists, do not pack that file.

**Do:**
1. `pack(bytes)`: only real JPEGs (magic bytes) from 32 KB to 64 MB. Encode, decode, compare the SHA-256, and keep it only when at least 5% smaller. Run in `catch_unwind`. Any problem: the original.
2. Cache `/data/auto_backup/packed/<sha256>.lep` plus an index by (path, size, mtime); remember "not worth it" too. Same content gives the same bytes, so full and world copies are still stored
   once. Give a cached file a fixed time so restic sees no change. Drop entries unused in the last run. Check `disk::reserve_bytes` before each write; when space is short, use originals.
3. One file at a time, on the backup thread; show progress ("Packing pictures 120 of 900").
4. Restore: after `extract`, unpack everything in `packed`, check size and SHA-256, write to a temp name, rename, delete the packed scratch file. A mismatch **fails the restore** with the file name; nothing live has been
   touched yet. Paths go through `content::below`. `room_for` must count the unpacked sizes. Covers full, world, import file and "add files".
   Refuse a manifest with an unknown codec or a higher format: "Update nd-world first".
5. `nd-gateway --unpack-backup <folder>` for someone who used plain restic; document it next to the manual restore steps.
6. Per destination `pack_jpeg: bool`, default false, with its hint and the size from Pass 1.

**Accept:** baseline, progressive, greyscale, CMYK, truncated and trailing-junk JPEGs all come back byte-identical; a corrupted packed file fails the restore and leaves the server as it was; the second run
adds nearly nothing; a repository holding both kinds of snapshots restores both; on -> off -> on works; turning it on changes no live file; a snapshot fixture made **before** this pass restores;
the CLI unpacks a plain `restic restore` result.

### Pass 5 - Lossless pictures from now on
**Files:** `imaging.rs`, `ai/imagegen.rs`, `edits/settings_saves.rs`, `edits/upload_parts.rs`, `entity_media.rs`, `startup.rs` (seed value for new databases only), `settings.html`; tests in `imaging.rs` and the picture-upload tests.

**Do:**
1. New `static_format` value `lossless`: a PNG becomes lossless WebP with `exact` (keeps colours under transparency) through the existing `webp` crate; everything else stays as uploaded.
2. Decode the result and compare all pixels, and use it only when at least 5% smaller; else keep the PNG. Keep the PNG when it is 16-bit, animated, or has tEXt/zTXt/iTXt, iCCP, eXIf or gAMA/cHRM chunks, so prompts and
   colours are never lost.
3. AI pictures: follow only `lossless`; with `avif`, `webp` or `none` they stay PNG as today. Return the URL of the file actually written, and check every reader that assumes `.png`.
   Report in `FORK_STATUS.md` whether Studio's PNGs carry text chunks: if they do, step 2 skips them and moving the prompt into WebP metadata is a follow-up.
4. **New installs** start with `lossless`. **Existing installs keep their saved value**, but Settings shows once, dismissible: "New pictures are currently saved at 90% quality and the uploaded
   file is deleted. Switch to lossless?" with a button. Do not switch by yourself.

**Accept:** pixel equality for RGB, RGBA (colour under alpha 0 included), palette and grey PNG; JPEG/GIF/AVIF uploads byte-identical on disk; a PNG with a prompt stays PNG and the prompt can still be read; thumbnails and `?display=1` work;
an existing database keeps `avif`; a new one has `lossless`.

### Pass 6 - Compressed JSON for phones
**Files:** new `src/compress.rs`, a layer in `lib.rs::router`, `pages.rs::html` (share the code); new `tests/http_compress.rs`.

**Do:** for GET/POST answers with status 200, no `Content-Encoding`, a body of **known** size from 1 KB to 8 MB, and a type of JSON, plain text, CSS, JS, XML or SVG: brotli 5 when accepted (respect `q=0`), else gzip 6. Fix `Content-Length`, add to `Vary` (never replace it).
More than 64 KB: compress on a blocking thread.
Never: `text/event-stream`, NDJSON, streamed bodies, 206 or `Content-Range`, HEAD, answers with an `ETag` or `Cache-Control: no-transform`, downloads (`Content-Disposition: attachment`), and routes that return
secrets (`/api/backups/`, account, login, token, key and settings routes): compressing secrets beside attacker-chosen text can leak them (BREACH). The map studio's own answers must pass unharmed.

**Accept:** the decoded body equals the uncompressed one; the first SSE event arrives without delay; ranges on audio/video unchanged; a client without `Accept-Encoding` gets the same bytes as before; the secret routes stay
plain; `/api/ai/tasks` and `/api/live-jobs` (which merge bodies) still work. Record before/after sizes of three real API answers.

### Pass 7 - Optional, only when Pass 1 shows the volume
* **7a WAV as FLAC in backups** (above about 300 MB of WAV): codec `flac` in `pack.rs`, using the ffmpeg in the image; PCM 16/24-bit only; store the bytes around the sound data; the same whole-file SHA-256 check. ffmpeg missing at restore: a clear error.
* **7b PNG in backups** (above about 1 GB of PNG): `preflate-rs` for the exact PNG stream + lossless WebP for the pixels. Prototype on 50 PNGs first; stop when the gain is below 25% or memory passes 512 MB.
* **7c Existing PNGs to lossless WebP** (M3), on the same undo store as Pass 8.

### Pass 8 - Make the existing lossy tool reversible
**Files:** `importer.rs::convert_images_sync`, new `src/originals.rs`, `import.html`; new `tests/convert_undo.rs`.

**Do:**
1. A preview first: number of files, size now, and an estimated size from up to 5 samples. Then a confirmation with the hint.
2. Move originals to `uploads/_originals/<batch>/...` with a journal (old URL, new URL, SHA-256) instead of deleting. Never serve that folder to players. Backups include it.
3. **Undo**: put the originals back and rewrite the references, in one transaction. References changed since are skipped and listed. Converted files are kept until the undo has committed.
4. **Remove originals**: a separate button with its hint and count. Never automatic.
5. Skip any picture whose result is not smaller.

**Accept:** convert then undo gives the same database rows and byte-identical files; a stop in the middle (test each step) loses nothing; players get 404 for `_originals`; disk space is checked before the start.

---

### Pass 9 - Optional: "Archive for cold storage" (A1)
Separate from the automatic backups, which stay restic. After Passes 1-6, if the owner wants it.

**Files:** new `src/cold_archive.rs` (routes `POST /export/cold-archive`, status, part download, delete; GM only), `Cargo.toml` (features `compress`, and `aes256` for a password, of `sevenz-rust2`: the crate is already a dependency for reading, but these two features are so far only on in the dev-dependency),
`templates/export_hub.html`, `static/js/cold-archive.js`, `docs/AUTO_BACKUP.md`; new `tests/cold_archive.rs`.

**Do:**
1. Use the job slot of the backups. Take the database with `verified_snapshot`, the files with the same staging as a full backup. Write `world.db`, `manifest.json`, `uploads/`, `maps/`, `cartographer/`: the layout of the Full Backup zip.
2. LZMA2 for the database and text; **store** media (`zipout::stored_kind`) in separate blocks, so damage stays local and hours are not spent on 0.3%.
3. Parts: "One file", 1 GB, 2 GB, 4 GB or a typed size, named `.7z.001`, `.002` (plain cuts that 7-Zip and PeaZip join), with `SHA256SUMS.txt`.
4. Read the finished archive back and compare the hash of every file **before** offering it. Free-space check first. One archive at a time in `/data/cold_archive/`; never part of a backup.
5. Text at the button: "Same quality, nothing is deleted. Makes a complete copy to keep elsewhere. It does not replace the automatic backups: it has no older versions, and it must be made again in full each time. Contains accounts and AI keys."
   At its delete button: "Deletes this archive from the server (SIZE). Downloaded copies are not affected. This cannot be undone here."
6. Restore: the docs explain unpacking it and zipping the folder again for the existing Full Backup restore. A direct 7z restore can follow later.
7. **9b, only on request:** "Strongest (very slow)" with `zpaq` / `zpaqfranz` as a pinned, checksummed program next to restic. Show the expected time, and that unpacking takes as long. Never the default.

**Accept:** the parts joined and opened by the real `7z` give a tree and database identical to the source; a missing or changed part is reported; players get 403; live files unchanged; too little space is refused before the start; a stop in the middle
leaves no half archive offered; both texts are tested.

---

## 7. What to tell the owner to expect
Suppose the 9.9 GB were 6 GB video/audio/recordings, 2.5 GB AVIF/WebP, 1 GB JPEG, 0.3 GB PNG, 0.1 GB database and text (**invented numbers**):
* JPEG packing saves about 0.22 GB, lossless PNG about 0.1 GB, previews up to about 0.7 GB: roughly 9.9 -> 8.9 GB.
* Everything except video and audio is about 2.9 GB: fits OneDrive's 5 GB, not Dropbox's 2 GB.
* Only video and audio is about 6 GB: fits MEGA, Google Drive, pCloud or Box, or stays on a NAS/PC.
Pass 1 replaces these numbers with real ones.

## 8. Decisions for the owner
1. Existing server: switch new picture uploads from AVIF 90% to lossless? It matches the stated wish; new pictures then take more space. (Recommended: yes. Pass 5 only offers it.)
2. Which clouds, once Pass 1 shows the sizes.
3. A cold-storage archive (Pass 9): wanted at all, and is plain 7z enough?
4. JPEG packing: is 22% of the JPEG volume worth the extra step in a manual restic restore?

## 9. Not verified
* What the owner's 9.9 GB consists of.
* Real recordings, music and AI pictures: only repository art and synthetic sound were used. Speed on the real server.
* Free-tier sizes at the providers themselves.
* restic 0.20's own tuning page was read in the `master` version, rclone's at the pinned version; `restic backup --help` was read from the pinned binary.
* The server's real CPU and whether the container reaches the T10. Media samples for 4.5 were small (0.5-2.1 MB each).
* LPAQ, BCM, BALZ/QUAD, FreeArc and packMP3 were not run; neural compressors were judged from published figures.
* zstd-compressed image layers (the registry's download host was blocked). Lepton 0.5.8 itself (measured with 0.5.9). No Rust was built for this plan.

## 10. Changes made while building it
* **Pass 1** also warns at the upload of MKV / AVI and similar (they are converted without any setting). "A preview" is judged by its size as well as its name:
  at most 440 px (`_thumb`) or 2,560 px (`_display`), so that somebody's own large picture with such a name is never taken for one. The routes are
  `GET /api/space`, `/api/space/duplicates`, `/api/space/unused`; the card is on the Export & Backup page. Recordings and session media are never listed as
  unused (their page lists the folder).
* **Pass 5** also keeps a PNG that has a `cICP` chunk or bytes after its end. "New install" means a database the server has just made; a database that was there,
  even one without a settings row, keeps AVIF. The offer's answer is remembered in `lossless_offer.done` beside the database. Studio's PNGs could not be checked.
* **Pass 8** never writes over a file that already has the new name. A stop while converting is cleared by the next conversion; after an undo the converted files
  are deleted only when nothing current names them.
* **Pass 9**: re-zipping for the Full Backup restore does not work above 8 GB or 20,000 files (that restore's limits), so the documented way back is to unpack
  into `restore_staging/` in the data folder and restart.

* **After the safety review**: previews of AVIF pictures (and files only named like previews) stay in backups, so leaving previews out saves less where
  pictures are AVIF. A converted picture's original stays in place while anything else names it, so bulk conversion can free less than its estimate.
  A staged restore is applied only when it verifies; the cold archive's manifest lists every file for that.
