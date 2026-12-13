# Microphone, recording and speech-to-text: improvement plan

Written 2026-12-13 by the planner (Opus) for Sonnet to carry out item by item, without asking questions. The owner asked for a plan
"to make microphone usage in nd-world better (not only for this microphone) with settings and features". The owner runs tabletop sessions as GM,
often from a phone or a PC browser. Speech-to-text and the LLM run on Unsloth Studio on a 16 GB GPU. The microphone is an
**EMEET OfficeCore M0 Plus** speakerphone, used over **Bluetooth**.

Read with: `CLAUDE.md` (server logic in Rust only, no Python and no hybrid fallback, a Rust test for every route and behaviour, Node tests for pure JS
helpers, never live data), `docs/LIVE_RECORDING_AUDIT.md`, `docs/STT_LIVE_AUDIT_2026-09.md`, `docs/UNSLOTH_PHASE0_FINDINGS.md` (the Studio STT contract),
`docs/I18N.md`, and `docs/CAMPAIGN_ROOM_PLAN.md` (the same plan format; its job pattern is reused here).

Line numbers are from commit `c8dc9e48` on branch `claude/github-repos-review-nett3f`. If lines have moved, find the code by the function name.

---

## 1. Findings (with evidence)

### 1.1 What already exists (keep it, build on it)

The live recorder in `static/js/session-detail.js` is already hardened by two audits (`docs/LIVE_RECORDING_AUDIT.md`, `docs/STT_LIVE_AUDIT_2026-09.md`):

* **Segments.** Each chunk is a separate `MediaRecorder` on one shared `getUserMedia` stream (`liveStartSegment`, `:1095-1161`; `_liveMicStream`, `:620-635`).
  The chunk length is per browser, from 60 s to 15 min (`liveChunkSeconds`, `:584-587`).
* **Uploads.** One queue, in order, with an in-flight 409 wait, a wait for 5xx and offline errors, and a parking state for 4xx (`liveProcessQueue`, `:963-1093`;
  `liveUploadFailureKind`, `:946-952`). Every chunk is also kept in IndexedDB until the server confirms it (`static/js/live-store.js`; recovery UI in
  `liveRecoverUnsent`, `:1404-1437`).
* **Watchers.** A level meter and a silence monitor (RMS < 0.004 for 150 s, `liveStartMeter`, `:750-777`; `static/js/live-health.js` `createSilenceMonitor`).
  A 1 s heartbeat detects a suspended tab (`liveBeat`, `:790-814`; `ndLiveHealth.detectPause`, 15 s grace). A dead mic gets a reconnect ladder of about 30 minutes
  (`liveHandleMicFailure`, `:1189-1250`). There is also `track.onended` / `onmute` (`liveWatchMicTracks`, `:1255-1265`), a screen Wake Lock (`:1272-1283`),
  loud alerts with a beep, the tab title and a desktop Notification (`liveRaiseAlert`, `:721-735`), and a status line that only says "saved" when it is true
  (`ndLiveHealth.summarize`).
* **Server.** `POST /api/sessions/{id}/live-transcript/append` (`rust/nd-gateway/src/ai.rs:2158-2340`) is idempotent per `recording_id:segment_index`.
  When "Save raw audio" is ticked it stores the raw segment under `uploads/live/<sid>/<rid>/<idx>.<ext>`, transcribes inline (one live STT call at a time,
  `live_stt_lock`) and appends the text to `game_sessions.live_transcript`.
* **STT.** `rust/nd-gateway/src/stt.rs` splits long audio with ffmpeg, re-encodes to Opus 16 kHz mono (falling back to MP3) for Studio's 25 MiB limit,
  saves a checkpoint after each piece, and collapses runs of 4 or more identical lines (`collapse_repeats`).
* **Durable recap.** "Summarize transcript" already runs as a background `audio_jobs` job (`session_recap`) that survives a closed page
  (`rust/nd-gateway/src/ai/recap_jobs.rs:1181-1215`, `text_recap_plan`).
* **Uploads folder.** `/uploads/live/...` is never served directly (`rust/nd-gateway/src/upload_files.rs:53`). Deleting a session or a world removes its audio
  (`edits/sessions.rs:171`, `edits/world_admin.rs:595`).

### 1.2 Real bugs

| # | Bug | Evidence | Fixed by |
|---|---|---|---|
| B1 | **Audio attachments fail in the Rust-only image whenever a Studio key is set.** This hits the AI Chat 🎤 button, the entity Ask-AI 🎤, the AI page's Speech tab "Record"/"Transcribe" and audio dropped into the Workbench composer. `attach_finish` returns `None` for audio with a key ("Python's"). In the Rust-only image the write dispatcher turns that into a generic **400** "This request could not be completed". | `rust/nd-gateway/src/edits/ai_attach.rs:61-64`; `proxy.rs:21-33` (declined write → 400); `docs/RUST_SWITCH_OFF.md:188` ("audio with a Studio key … stay Python's") | MIC-02 |
| B2 | **The pre-flight STT check of a live recording is dead whenever a key is set.** `live_transcript_check` returns `None` when a key exists, which gives a 501 in this image. The page ignores non-OK answers, so it never warns. | `apis.rs:3161-3178`; `session-detail.js:831-843` (`if (!res.ok) return;`) | MIC-10 |
| B3 | **The raw table audio can be downloaded by players.** `GET /api/sessions/{id}/live-audio` and `/live-audio/download` use `session_view_gate`, which lets anyone in the world whose "sessions" section is not `none` through. Raw table audio contains everything said at the table, including GM secrets. | `edits/ai_attach.rs:614-640`; `apis.rs:3130` | MIC-10 |
| B4 | **The recording cannot be played or seeked in the browser.** Any `Range` / conditional request on `/live-audio/download` returns `None`, which is a 501 here. `<audio>` elements always send `Range`. | `apis.rs:3122-3124`; `files.rs:1` (the file sender supports Range) | MIC-10 |
| B5 | **Safari/iOS recordings get the wrong extension.** `ndMicFilename` maps `audio/mp4` to `recording.webm`. The server stores an MP4 file named `.webm`, Studio receives a misnamed file, and the ffmpeg concat for "Download recording" mixes containers. | `static/js/nd-base-fetch-guard.js:207-211` | MIC-04 |
| B6 | **A reconnect after a Bluetooth drop opens the *default* device, not the one that was recording.** Every `getUserMedia` call has no `deviceId`. When the BT speakerphone drops, the browser or OS often falls back to the built-in mic. The recording then "recovers" on the laptop mic and nobody is told. | `session-detail.js:1223-1225`, `:1342-1344`; `nd-base-fetch-guard.js:149-151` | MIC-04, MIC-08 |
| B7 | **A muted mic is not counted as lost time.** `onmute` only shows a small amber line (`:1262`). A hardware mute on the speakerphone usually sends digital silence (RMS exactly 0) and is reported only after 150 s, by the same quiet-room threshold. | `session-detail.js:1262`, `:763` | MIC-08 |
| B8 | **False "this computer was paused" alerts are possible in a background tab.** The pause detector compares only wall-clock heartbeats (15 s grace). Chrome's intensive timer throttling of hidden pages can space 1 s timers about a minute apart, while `MediaRecorder` keeps recording. This is **not verified**: Chrome may exempt pages that capture audio. | `session-detail.js:790-797`; `live-health.js` `detectPause` | MIC-09 |
| B9 | **Segments are cut on a timer, in the middle of words.** `setTimeout(stop, chunk)` cuts wherever the speaker is (`:1157-1159`). Each segment is transcribed alone, so a word at the seam is lost or garbled. There is no overlap. | `session-detail.js:1157-1159` | MIC-14 |
| B10 | **Silent segments are sent to the GPU, and that feeds Whisper hallucinations.** Every segment goes to Studio. The code's own comment cites a real 3.5-hour session with pages of "Редактор субтитров…", the classic Whisper hallucination on silence or music. | `session-detail.js:573-577`; `ai.rs:2323-2335` | MIC-15 |
| B11 | **The live transcript is one flat string.** Chunks are joined with a single space (`live_commit`, `ai.rs:2295-2298`). There are no timestamps, paragraphs or gap markers. A retried chunk lands out of order (`liveRetryFailedChunks` comment, `:692-696`). Gaps are shown once in an alert and then forgotten. | `ai.rs:2295-2298`; `session-detail.js:649`, `:692-696` | MIC-12, MIC-18 |
| B12 | **Saving live audio ignores the free-space guard (`ND_MIN_FREE_MB`).** It fails only when the disk is already full (507 after the write fails). | `ai.rs:2254-2260` vs `disk.rs:14-21` | MIC-12 |
| B13 | **The upload is tied to the transcription.** Each upload request waits for Studio, so after Stop the GM must keep the tab open until the slowest chunk is transcribed (the UI says so: "Keep this page open until it says saved"). The audio may already be on the server, but nothing on the server transcribes it once the page is gone. | `ai.rs:2314-2340`; `live-health.js` `summarize` (stopped branch) | MIC-12, MIC-13 |
| B14 | **The recorder's pure logic has no tests any more.** `live-health.js`, `live-store.js` and `nd-dictate.js` say "tested … tests/test_live_health.py", but `tests/` is empty (the Python tests were removed). No Rust test calls `/live-transcript/append`, and `stt.rs` has no tests. | `ls tests` (only `__pycache__`, `_data`); `grep -rn live-transcript rust/nd-gateway/tests` → nothing | MIC-01 |

### 1.3 Limitations (not bugs, but they cost transcript quality or the GM's attention)

* **No device choice anywhere.** Every recorder takes the browser's default input. Nothing shows which device actually opened (`track.label`) or what it delivers.
* **One fixed processing set.** `echoCancellation`, `noiseSuppression` and `autoGainControl` are all on, everywhere (`nd-base-fetch-guard.js:150`). A speakerphone with its own DSP
  gets processed twice. I checked in Chromium with a fake device: AGC visibly re-levels the signal (RMS 0.07 → 0.02 over 2 s on a steady tone).
* **128 kbps stereo-capable Opus by default.** Checked in the pre-installed Chromium: `new MediaRecorder(stream)` gives `audio/webm;codecs=opus` at
  `audioBitsPerSecond = 128000`, about 58 MB per hour of saved audio. Speech needs 24-32 kbps mono. The track opens with `channelCount: 2` unless asked for 1 (checked).
* **`getSettings().sampleRate` does not tell call quality from full quality.** Checked: a 16 kHz WAV fed as a fake device reports `sampleRate: 44100/48000`, because
  browsers resample. Bluetooth narrow-band (8 kHz) or wide-band (16 kHz) audio will look like 48 kHz too. **The real bandwidth has to be measured from the
  spectrum** (MIC-03 `classifyBandwidth`).
* **Studio gets only `model` and `file`.** No `language`, no `prompt` and no `response_format` are sent (`stt.rs:163-167`), and only `text` is read from the answer (`:178`). Short
  chunks of quiet table noise invite wrong-language guesses. The owner's tables are probably Russian-speaking (the hallucination above).
* **No mic in the Workbench composer** (`workbench-chat.js:340-349`: attach, paste and drop only). The AI Chat mic records one clip and attaches it as a file, not as text.
* **"Not supported in this browser" is wrong for an insecure page.** `http://192.168.x.x` has no `navigator.mediaDevices` at all, and the message
  (`session-detail.js:1329-1331`) sends the GM hunting for another browser instead of the https address.
* **No retention, no delete-audio action, no total size.** Clearing the transcript leaves the audio (`edits/sessions.rs:186-190`). `/admin/backup.zip` includes `uploads/live`
  (`export.rs:323`), so backups grow with every session.
* **The live transcript is readable by players with session view access** (`apis.rs:2537-2558`: `/sessions/{id}/transcript.md`, read-gated by the sessions section). This is a
  product choice → OD-3.

### 1.4 Checked and dropped

* **Byte-range resumable upload inside a segment.** A 60 s segment at 32 kbps is about 240 KB, and a 15-minute one about 3.6 MB. The whole-segment upload with an idempotent
  `(recording_id, segment_index)` key is already "resumable" at segment granularity. A tus-style protocol would add surface for no gain. **Decision: keep
  whole-segment uploads; make the server *store first, transcribe later* (MIC-12).**
* **Server-side VAD with ffmpeg `silencedetect` for cut points.** The cut has to happen *while recording* (MediaRecorder has no splice), so the cut point must be found
  in the browser. The page already computes RMS at 10 Hz for the meter. **Decision: a cheap energy VAD in the browser for cut points and silence flags
  (MIC-14); ffmpeg `volumedetect` on the server only to confirm a segment the client calls silent before skipping STT (MIC-15).** ffmpeg and ffprobe are in the
  image (`Dockerfile:12`, `:50`) and on this machine.
* **Real diarization.** One table mic and no diarization model in Studio (not in `UNSLOTH_PHASE0_FINDINGS.md`) make it unreliable. Only manual tags and an optional LLM guess
  (OD-4) are planned.
* **The browser's own speech recognition (Web Speech, `nd-dictate.js`) for the GM's tools.** Chrome sends the audio to Google, and the owner runs a local GPU for exactly this.
  It stays only where it is (the player journal). Studio STT is used everywhere else.

### 1.5 What was verified in this planning session, and what was not

* **Verified in the pre-installed Chromium** (`/opt/pw-browsers`, Node Playwright 1.63 at `/opt/node-tools/node_modules`) with
  `--use-fake-device-for-media-stream --use-fake-ui-for-media-stream --use-file-for-fake-audio-capture=<wav>`, served from `http://localhost`:
  * `enumerateDevices()` lists `Fake Default Audio Input`, `Fake Audio Input 1` and `Fake Audio Input 2`. Choosing one by `deviceId: {exact}` works, and `track.label` reports it.
  * The WAV content reaches the stream (the analyser read RMS 0.088 on a tone, then exactly 0.000 on digital silence). The `%noloop` suffix stops looping
    (silence after the end). **The track does not end by itself**, so a device that "ends" must be simulated (MIC-06).
  * `getCapabilities()` offers `echoCancellation`, `noiseSuppression`, `autoGainControl` and `voiceIsolation` (true or false). `sampleRate` is 44100-48000 whatever the WAV is.
  * `MediaRecorder.isTypeSupported`: webm/opus is true, ogg/opus false, audio/mp4 true. `audioBitsPerSecond: 32000` is honoured.
* **Not verified:** anything on a real Bluetooth device, iOS Safari, Android Chrome or the M0 Plus. I did not check which multipart fields Studio's
  `/v1/audio/transcriptions` accepts beyond `model` and `file`; `UNSLOTH_PHASE0_FINDINGS.md` only verifies `file` + `model`. No cargo build or test was run.
  The disk had **7.7 GB free** with `rust/target` at 14 GB, and `rust/target/release/nd-gateway` does not exist. Integration tests run in process
  (`tests/common/mod.rs`) and need no release binary.

---

## 2. Bluetooth and the M0 Plus: known vs assumed, and the owner's hardware test

### 2.1 Known / assumed

| Statement | Status | Source / reasoning |
|---|---|---|
| M0 Plus: four microphones, 360° pickup, built-in noise cancelling and echo removal, USB-C or Bluetooth 5.0, daisy-chain | Retailer listings (owner's brief); BT 5.0 is consistent across listings | Not checked by me on the maker's page |
| M0 Plus: 2600 mAh battery, about 10 m BT range, about 3 W speaker | Retailer listing / a review, unverified | web search 2026-12-13 |
| The original **M0** (not the Plus) datasheet lists a **16 kHz** microphone sample rate ("HD Voice") | Datasheet of a different model | [EMEET M0 datasheet](https://cdn.shopify.com/s/files/1/0594/9472/7851/files/Datesheet_M0.pdf) |
| While a Bluetooth device's mic is in use, the link switches to the call profile (HFP/HSP): **8 kHz narrow-band (CVSD)** or **16 kHz wide-band (mSBC)**, and the **speaker output becomes mono call quality too** | General Bluetooth Classic behaviour; **assumed** for the M0 Plus (no listing names its codecs) | Owner test 4 tells which one |
| On Windows a BT speakerphone shows up as two devices ("Headset/Hands-Free" with the mic, "Speakers/Headphones" stereo). Chrome may pick the *communications* default | Common Windows behaviour, **assumed** | Owner test 2 |
| Browsers may silently use the built-in mic when the BT mic is not available or drops | Common, **assumed**; the current code makes it likely (B6) | MIC-04/08 detect it |
| iOS (every iOS browser is WebKit) does not let a page choose the input; it uses the system route (the BT mic when connected) | **Assumed** (WebKit behaviour as commonly reported) | Owner test 8 |
| iOS Safari suspends capture when the page goes to the background or the screen locks | **Assumed** | Owner test 8; the Wake Lock keeps the screen on |
| Android Chrome keeps capturing for a while with the screen off, but may not route to the BT mic, and device selection is limited | **Assumed**, varies by version | Owner test 8 |
| A hardware mute usually delivers digital silence and the page cannot see the button | **Assumed** (normal for USB/BT devices) | MIC-08 detects exact zeros |
| The device can sleep or power down after idle; the link can drop at the range edge | **Assumed** | Owner tests 5 and 7 |
| Whisper-family models work internally at 16 kHz, so 16 kHz wide-band loses little; 8 kHz narrow-band costs a noticeable share of words | General ASR knowledge; **the size of the loss is assumed** | Owner test 6 compares |
| USB-C gives a USB audio device with no profile switch and probably at least 16 kHz | **Assumed** | Owner test 6 |

### 2.2 What this means for the design

1. Show the **real device label** and the **measured bandwidth** (narrow / wide / full), and warn loudly when the device is not the chosen one (MIC-03/04/05/07).
2. Do not trust `getSettings().sampleRate`: measure the spectrum (verified above).
3. Reconnect to **the same device by label**; if it cannot be found, say so and record on the fallback only with a loud warning (MIC-08).
4. A speakerphone already cleans the audio: offer a preset that turns off the browser's noise suppression and AGC, and let a 5-second A/B test with the STT result
   decide (MIC-11). Starting values are given in MIC-03, but **the owner's A/B result wins**.
5. Warn that **music or ambience played through the same Bluetooth speakerphone drops to call quality while the mic is open** (UI text in MIC-05).

### 2.3 Manual hardware test script for the owner (about 30 minutes; most steps need Phase 1 shipped, steps 1-3 work today)

Use a copy of a world, never the live one, or just a throwaway session. Write down what you see at each step and paste it to the next planning session.

1. **Pair and label.** Pair the M0 Plus over Bluetooth with the PC. Windows: Settings → System → Sound → Input lists the device. Note the exact name(s), for example
   "Headset (EMEET …) Hands-Free". macOS: open *Audio MIDI Setup*, select the M0 input and note the **sample rate** it shows (8000 = narrow-band, 16000 = wide-band).
2. **Which mic does the browser use today?** Open nd-world over **https** (not a LAN `http://192.168…` address). In Chrome, `chrome://settings/content/microphone` shows the
   default device. Start a live recording on a test session, speak, stop, and check the transcript. Then repeat with the M0 switched **off**: does it still
   record (meaning the built-in mic)?
3. **Output drop.** Play music from the PC through the M0, then start recording. Does the music turn thin/mono? (Expected with HFP.)
4. **Quality readout (after MIC-05/07).** Settings → Microphone → choose the M0 → *Test microphone*. Note the label, the "Quality" line (phone-call / wide-band / full) and the
   noise floor. Repeat over USB-C.
5. **Drop test.** Record 5 minutes. Walk the M0 out of range or switch it off for about 20 s, then bring it back. Note: how fast the alert came, whether it reconnected
   **to the M0** (label), and whether a gap marker appeared in the transcript (after MIC-18).
6. **A/B and USB vs BT.** Read this aloud from your normal seat, then from the far end of the table, with each preset (MIC-11 runs it), over BT and then over USB-C:
   *"Captain Varga Orlov met the Silver Wardens at Kessa Morn's tavern. Roll initiative: fourteen plus three, the goblin shaman casts Frostbite."*
   (Swap in names from your own campaign.) Note which preset and connection got the names right.
7. **Mute and sleep.** Press the M0's mute button for 40 s while recording: how long until the page warns? (Target after MIC-08: about 10-20 s.) Then leave the
   M0 connected and idle for 30 minutes and start recording: does it wake?
8. **Phones.** Android Chrome and iOS Safari, M0 connected: start a recording, check the label shown, lock the screen for 2 minutes, unlock, stop. Is that stretch in the
   transcript or marked as a gap?
9. **Studio fields (after MIC-16).** With the STT language set to your table language, record the step 6 text and compare with "auto". With vocabulary on and off
   (MIC-17), check whether the names come out right. This is the only way to learn whether Studio *uses* `language` / `prompt` rather than just accepting them.

---

## 3. The phased plan

Every item has: Problem/evidence, Change, Tests, Verify, Risks/Rollback, Depends on, Status. Sizes: S (under an hour of work), M (a few hours), L (most of a
session). **Phase 1** = reliability and visibility. **Phase 2** = capture and STT quality, storage, upload resilience. **Phase 3** = table-top features and the
post-session job. **Phase 4** = polish.

Common names used below:
* `PREFS_KEY = 'ndMic:v1'`: per-browser microphone prefs in localStorage, `{deviceId, label, groupId, preset, overrides, updatedAt}`. Always read and write it in try/catch.
* `window.__ndMicTuning`: an optional object that **tests** set (via a Playwright init script) to shorten thresholds such as `{digitalSilenceSec, chunkSeconds, silentAfterSec}`.
  Production code reads it with `Object.assign({}, DEFAULTS, window.__ndMicTuning || {})`. It is never set by the app itself.
* "session editor" means `p.user_id > 0 && crate::pages::edit_level(&p, &world, "sessions") == Some(true)`, exactly the check `live_plan` uses (`ai.rs:2208`).
* New Rust modules follow the `campaign_summary.rs` shape: `pub fn handles(method, path) -> bool` and `pub async fn serve(cfg, req) -> Option<Response<Body>>`,
  wired in `lib.rs` next to `campaign_summary::handles` (`lib.rs:351-355`) with the same `NOT_IMPLEMENTED` fallback.
* Node tests go in `rust/nd-gateway/tests/<name>.js` (CI runs `node --test rust/nd-gateway/tests/*.js`). They must **not** require Playwright.
  Browser tests go in `rust/nd-gateway/tests/browser/` (not picked up by CI; see MIC-06).

---

### Phase 1: reliability and visibility

### MIC-01 Safety net: tests for the recorder that exists today (M)
Status: DONE 5fc4d084

**Problem/evidence:** B14. Every later item changes this code, and none of it is covered.

**Change (tests only, plus one helper):**
* `rust/nd-gateway/tests/common/mod.rs`: add `pub async fn send_multipart(app, path, cookie, fields: &[(&str, &str)], file: Option<(&str, &str, &str, Vec<u8>)>) -> (StatusCode, HeaderMap, String)`
  (the file tuple is field name, filename, content type, bytes). Copy the boundary pattern from `tests/disk_guard.rs:10-20`.
* `rust/nd-gateway/tests/live_recording.rs` (new): a mock Studio (`common::mock_studio`) whose `/v1/audio/transcriptions` handler counts calls and answers
  `{"text":"chunk <n>"}`. Create a session with `INSERT INTO game_sessions (id, world_id, session_num, title) VALUES (701, 1, 1, 'Mic')`. Then
  `common::point_ai_at(&t, &url)`.
* `rust/nd-gateway/tests/live_health.js` (new), requiring `../../../static/js/live-health.js` (it attaches `ndLiveHealth` to `globalThis`).
* `rust/nd-gateway/tests/live_store.js` (new): an in-memory fake `indexedDB` (open → onupgradeneeded/onsuccess, `transaction().objectStore()` with put/delete/getAll
  and `tx.oncomplete` fired with `setTimeout(0)`). Use `ndLiveStore.create(fake)`.
* Fix the stale comments that cite `tests/test_live_health.py` in `live-health.js:1`, `live-store.js:10` and `nd-dictate.js` header so they name the new files.

**Tests:**
* `live_recording.rs`:
  * `append_transcribes_once_per_segment_and_a_retry_adds_nothing`: two POSTs of the same `recording_id` (32 hex) and `segment_index=0` → both 200, the mock is called once, and the transcript is `"chunk 1"`.
  * `append_keeps_order_of_text_and_saves_raw_audio_when_asked`: `save_audio=1` → the file exists under `uploads/live/701/<rid>/000000.webm` and `GET /api/sessions/701/live-audio` gives count 1.
  * `append_maps_studio_errors`: mock 503 → the route answers 503; mock 409 "STT model 'small' is not downloaded" → 400 with that text.
  * `a_player_cannot_append`: `common::add_user(&t, 50, "p@x.test", "player")`, log in → not 200.
  * `clear_empties_text_and_keys`: POST `/api/sessions/701/live-transcript/clear` → transcript "", and the same segment can be appended again.
* `live_health.js`: `test('summarize says saved only when nothing is waiting')`, `test('silence monitor fires once after the threshold and recovers')`,
  `test('reconnect delays are 1,2,3 s then 15 s')`, `test('detectPause needs more than the grace')`, `test('storeKey round-trips through parseStoreKey')`.
* `live_store.js`: `test('put, list by session in recording/segment order, remove')`, `test('no indexedDB resolves false and empty lists')`.

**Verify:** `cd rust && cargo test -p nd-gateway --test live_recording`; `node --test rust/nd-gateway/tests/live_health.js rust/nd-gateway/tests/live_store.js`.

**Risks/Rollback:** none (tests only). If a test exposes a real difference from the behaviour described here, write the test to the *current* behaviour,
add a `// MIC-xx changes this` note, and record it in the commit message.

**Depends on:** none.

### MIC-02 A Rust transcription route, and audio attachments that transcribe in the Rust-only image (M)
Status: DONE ecf059e2

**Problem/evidence:** B1. Dictation and the mic test (MIC-11, MIC-21) also need a "transcribe this clip, store nothing" route.

**Change:**
* New module `rust/nd-gateway/src/mic.rs` (`handles` / `serve`, wired in `lib.rs`; `pub mod mic;` in `lib.rs`). Routes:
  * `POST /api/stt/transcribe`: multipart `file` (an audio extension from `ai.rs` `LIVE_AUDIO_EXTS`; at most `MAX_AI_ATTACHMENT_BYTES` or 25 MiB), plus optional text fields
    `language` and `prompt` (ignored until MIC-16 says Studio accepts them). It writes the bytes to a temp file (`tempfile`), calls
    `crate::stt::one_file(&backend, &path, &model)` with `model = crate::stt::stt_model(&cfg)`, deletes the temp file, and answers
    `{"text": collapse_repeats(text).trim(), "model": model, "seconds": <ffprobe duration or null>}`.
    Errors use the `live_transcript_append` mapping: retryable → 503, other → 400 with the message, no key → 400 "no Studio API key is set (Settings → System)".
  * `POST /api/stt/transcribe-upload`: JSON `{"url": "/uploads/ai_attachments/<name>"}`. It accepts only that prefix and a name with no `/`, `\` or `..`, and the file must exist.
    It transcribes that file and answers like the route above.
  * Access for both: the same rule as `require_ask_ai` (`edits/ai_attach.rs:7-17`): the GM, or a member of the active world whose world has
    `players_can_ask_ai` or `players_can_use_ai_chat`. Build the page context with `crate::layout::build` inside `spawn_blocking`, like `live_plan`. Never hold a DB
    connection across the STT call.
* `edits/ai_attach.rs` `attach_finish`, audio branch: when `crate::config::python_free()` and a key is set, answer
  `{"kind":"audio","url":…,"name":…,"text":"","needs_transcript":true}` instead of `return None`. Keep the non-Python-free path unchanged.
* `static/js/ai-attachments.js` `addFiles`: when `data.needs_transcript`, set `entry.transcribing = true` and render "🎵 name (transcribing…)". Then `POST /api/stt/transcribe-upload`
  `{url}` and put the answer into `entry.text`. On an error set `entry.error`. `take()` must skip entries still transcribing (treat them like `uploading`), and
  `hasPending()` counts them.
* `static/js/ai-chat-speech.js` `spTranscribeFile`: the same follow-up when `data.needs_transcript`.

**Tests:** `rust/nd-gateway/tests/mic_stt.rs` (new; mock Studio answers `{"text":"hello table"}` and records the multipart `model` field):
* `transcribe_returns_the_text_and_stores_nothing`: multipart to `/api/stt/transcribe` → 200, text "hello table", model "small"; no new file under `uploads/`.
* `an_audio_attachment_asks_for_its_transcript_then_gets_it`: `/api/ai/attachments/upload` with `clip.webm` → 200 and `needs_transcript == true`; then `/api/stt/transcribe-upload`
  with that url → "hello table".
* `transcribe_upload_refuses_paths_outside_ai_attachments`: `/uploads/ai_attachments/../world.db` → 400 and `/uploads/live/x.webm` → 400.
* `a_player_without_ai_access_is_refused` → 403. `no_key_is_a_clear_400` (clear `llm_api_key`, unset `UNSLOTH_API_KEY`) → 400 whose detail contains "Studio API key".
* Node: nothing new (the attachment logic is DOM code). Browser coverage comes in MIC-06.

**Verify:** `cd rust && cargo test -p nd-gateway --test mic_stt`; `cd rust && cargo test -p nd-gateway --test live_recording` (unchanged).

**Risks/Rollback:** a long clip takes as long as Studio needs; the Cloudflare tunnel cuts at about 100 s. The UI already offers the 🔒 background job for long memos, so add
"For recordings longer than about a minute, use 🔒" to the 503/timeout message. Revert the commit to roll back.

**Depends on:** MIC-01 (the `send_multipart` helper).

### MIC-03 `nd-mic-core.js`: the pure microphone logic, tested under Node (M)
Status: DONE 6d2d618c

**Problem/evidence:** device choice, presets, bandwidth, level math and error advice do not exist (section 1.3). They must be pure so Node can test them.

**Change:** new `static/js/nd-mic-core.js`, a UMD module in the style of `live-health.js` (`root.ndMicCore = api`, and `module.exports = api` when `module` exists). It has no DOM access.
* `PRESETS`. Starting values; the owner's A/B (MIC-11) may change them later:
  * `laptop`: "Laptop or phone mic": EC on, NS on, AGC on, `bitrate: 32000`. **This is the default** (today's processing).
  * `speakerphone`: "Conference speakerphone / Bluetooth headset": EC on (it only cancels what this browser plays), NS off, AGC off (the device does both),
    `bitrate: 32000`.
  * `studio`: "Studio / USB mic": EC off, NS off, AGC off, `bitrate: 48000`.
  * Every preset: `channelCount: 1`, `sampleRate: {ideal: 48000}` (never force 16000: browsers may refuse), `voiceIsolation: false`.
* `resolvePreset(id, overrides)`: an unknown id → `laptop`; overrides may set only `ec`, `ns`, `agc` (booleans) and `bitrate` (one of 16000, 24000, 32000, 48000, 64000).
* `buildConstraints(prefs, deviceId)` → `{audio: {deviceId: {exact: id}} (only when id is given), echoCancellation, noiseSuppression, autoGainControl, channelCount: {ideal: 1}, sampleRate: {ideal: 48000}}`.
* `normLabel(label)`: lower case; strips the leading "default - " / "communications - " and a trailing "(xxxx:xxxx)" USB id; collapses spaces.
  `matchDevice(devices, saved)` → `{device, how}` where `how` is `'id'` (same deviceId), `'label'` (exact label), `'fuzzy'` (same `normLabel`), or `{device: null, how: null}`.
  `isWrongDevice(trackLabel, savedLabel)` → true when both are non-empty and their `normLabel`s differ.
* Level math: `rmsOf(buf)`, `peakOf(buf)`, `dbfs(x)` (`20*log10(max(x, 1e-9))`), `clippedRatio(buf)` (|x| ≥ 0.99). `createLevelTracker(opts)` with
  `push({rms, peak, clipped, zeros, now})` → `{db, peakDb, noiseFloorDb (20th percentile of the last 30 s), clipping (clipped ratio > 0.001 over 2 s),
  tooQuiet (voice-active frames in the last 30 s whose peak stays below -35 dBFS), digitalSilence (every sample exactly 0 for ≥ digitalSilenceSec, default 8)}`.
  `zeros` is "every sample in the buffer was exactly 0".
* `createBandwidthEstimator({sampleRate, fftSize})` with `push(freqDb)` (from `AnalyserNode.getFloatFrequencyData`). Count only frames where the 300-3000 Hz band
  mean is above -70 dB (voiced). Keep a running mean of each bin over voiced frames. `result()` → `null` before 20 voiced frames, else `{cutoffHz, cls, voicedFrames}`.
  `cutoffHz` is the highest frequency whose running mean is within 45 dB of the 300-3000 Hz mean, ignoring single isolated bins. `cls` is `'narrowband'` (< 4.5 kHz),
  `'wideband'` (< 8.5 kHz), `'superwide'` (< 12.5 kHz) or `'fullband'`.
* `describeQuality(cls)` → `{short, text, level}`:
  * narrowband: "Phone-call quality (about 8 kHz)": "Bluetooth hands-free mode. Speech-to-text will miss more words; use USB if you can." (level `warn`)
  * wideband: "Wide-band call quality (about 16 kHz)": "Fine for speech-to-text." (`ok`)
  * superwide/fullband: "Full quality". (`ok`)
* `micErrorAdvice(err, env)`. `env` is `{secure, hasMediaDevices, hasMediaRecorder, ua, host}` and the result is `{title, steps: [..]}`. The platform comes from the UA: iOS
  (iPhone/iPad, or Macintosh + touch), Android, Windows, macOS, other.
  * Insecure page (`!secure` or `!hasMediaDevices` on an http non-localhost host): "This page is not secure (http), so the browser blocks the microphone. Open nd-world through
    its https address (your tunnel) or http://localhost on this computer."
  * `NotAllowedError`, per platform: Chrome/Edge desktop: the lock icon → Site settings → Microphone → Allow. Windows also: Settings → Privacy & security →
    Microphone → "Let desktop apps access". macOS also: System Settings → Privacy & Security → Microphone → the browser. iOS: Settings → Safari (or the browser) →
    Microphone, or "aA" → Website Settings. Android: the lock icon → Permissions → Microphone, and Android Settings → Apps → the browser → Permissions.
  * `NotFoundError`: "No microphone found. Is the Bluetooth device connected (and paired as a headset)?" On Windows, the device must show under Sound → Input.
  * `NotReadableError` / `TrackStartError`: "The microphone is busy or switching. Close Teams/Zoom/Discord or other apps using it, or reconnect the Bluetooth device."
  * `OverconstrainedError`: "The chosen microphone is not available. Pick one again in Microphone settings."
  * No MediaRecorder: "This browser cannot record audio (iOS needs 14.3 or newer)."
  * Anything else: the error's name and message.
* `pickMime(isTypeSupported)` → the first supported of `audio/webm;codecs=opus`, `audio/ogg;codecs=opus`, `audio/mp4;codecs=mp4a.40.2`, `audio/mp4`, else `''`.
  `filenameFor(mime)` → `recording.webm` / `.ogg` / `.m4a` (any mp4) / `.wav`.
* `readPrefs(storage)` / `writePrefs(storage, prefs)` with `PREFS_KEY`. They never throw and drop unknown keys.

**Tests:** `rust/nd-gateway/tests/mic_core.js` (new):
* `test('presets resolve with overrides and unknown ids fall back to laptop')`: `resolvePreset('nope').id === 'laptop'`; `resolvePreset('speakerphone').ns === false`;
  an override `{ns: true, bitrate: 999}` keeps `ns: true` and the default bitrate.
* `test('constraints carry an exact device only when given and always ask for mono')`.
* `test('devices match by id, then label, then normalised label')`: "Default - Headset (EMEET M0 Plus)" matches a saved "Headset (EMEET M0 Plus)" as fuzzy; a different
  device gives null. `isWrongDevice('MacBook Pro Microphone', 'Headset (EMEET M0 Plus)') === true`.
* `test('level tracker flags clipping, too quiet and digital silence')`: feed synthetic frames (clipped 0.5% for 2 s → clipping; peaks at -40 dBFS with activity
  for 30 s → tooQuiet; 9 s of `zeros: true` → digitalSilence).
* `test('bandwidth estimator classifies synthetic spectra')`: build `Float32Array` dB spectra (fftSize 2048, sampleRate 48000) flat at -40 dB up to 3.4 kHz and
  -120 above → narrowband; up to 7.5 kHz → wideband; up to 16 kHz → fullband; fewer than 20 voiced frames → null.
* `test('error advice names the fix per platform')`: an insecure `http://192.168.1.5` gives a title containing "not secure"; NotAllowedError with a Windows UA mentions
  "Privacy & security"; with an iPhone UA mentions "Settings → Safari"; NotReadableError mentions "busy".
* `test('mime and filename: mp4 is m4a')`: `filenameFor('audio/mp4') === 'recording.m4a'`.
* `test('prefs survive a throwing storage')`: a storage whose getItem throws → defaults, no throw.

**Verify:** `node --test rust/nd-gateway/tests/mic_core.js`.

**Risks/Rollback:** the thresholds are heuristics. They live in one `DEFAULTS` object so the owner's tests can tune them. New file only.

**Depends on:** none.

### MIC-04 Every recorder uses the chosen device and preset, mono, low bitrate and the right filename (M)
Status: DONE e2be2130

**Problem/evidence:** B5, B6, the 128 kbps default, the fixed constraints (section 1.3).

**Change:**
* `assets/templates/base.html`: load `/static/js/nd-mic-core.js?v={{ asset_v('js/nd-mic-core.js') }}` right before `nd-base-fetch-guard.js` (find where that is included; keep the
  same attributes).
* `static/js/nd-base-fetch-guard.js`:
  * New `async function ndMicOpen(opts)`: read the prefs (`ndMicCore.readPrefs(localStorage)`), list devices (`enumerateDevices`; labels are empty until permission is
    given, so after the first `getUserMedia` list them again and save the label), and pick with `matchDevice`. Call `getUserMedia(buildConstraints(preset, deviceId))`.
    On `OverconstrainedError` / `NotFoundError` with a deviceId, retry once without a deviceId and mark `fallback: true`. Return
    `{stream, track, label, settings: track.getSettings(), preset, fallback, wrongDevice: isWrongDevice(track.label, prefs.label)}`. When the prefs have no label
    yet, save the opened track's label as the remembered device.
  * `ndMicRecorder(onStop, onError, existingStream, opts)`: when it acquires its own stream, use `ndMicOpen`. Build the `MediaRecorder` with
    `{mimeType: ndMicCore.pickMime(MediaRecorder.isTypeSupported), audioBitsPerSecond: preset.bitrate}` (drop `mimeType` when `pickMime` gives `''`). If the constructor throws with
    the options, retry with no options (old Safari).
  * `ndMicFilename(mime)` → `ndMicCore.filenameFor(mime)`.
  * `ndToggleAttachMic`: replace `alert('Microphone error: ' + err.message)` with an alert of `micErrorAdvice(err, env)` (title plus steps joined by newlines).
* `static/js/session-detail.js`:
  * `toggleLiveRecording` (`:1342`) and `liveHandleMicFailure` (`:1223`): open the stream with `ndMicOpen()`. Keep the result in `_liveMicInfo`. The reconnect ladder asks for
    **the same device** (MIC-08 adds the fallback rules).
  * After opening, show `🎙 <label> · <preset label>` in a new `<span id="live-mic-label">` (in `sessions/detail.html` next to `#live-level`, line `:358`). When
    `wrongDevice` or `fallback` is set, raise `liveRaiseAlert('⚠ Recording from "<label>", not your chosen microphone "<saved label>". Change it in 🎙 Microphone settings.', {beep: false})`.
  * The unsupported/insecure messages (`:1329-1331`, `:1346`) use `micErrorAdvice`.
* `static/js/session-detail-common.js` `toggleMicRecording` and `static/js/ai-chat-speech.js` `spToggleMic`: no change needed beyond `ndMicRecorder` (they inherit it), but add
  `.catch(err => …)` on their `start()` promise (`LIVE_RECORDING_AUDIT.md` item 9).

**Tests:**
* `rust/nd-gateway/tests/mic_core.js`: `test('preset bitrate and mime are what the recorder will ask for')` asserts `pickMime(t => t === 'audio/mp4') === 'audio/mp4'`
  and `resolvePreset('laptop').bitrate === 32000`.
* The browser behaviour is tested in MIC-06 (`mic_device.test.js`).
* Rust: `live_recording.rs` `append_accepts_m4a`: a segment named `recording.m4a` → 200 and stored as `000000.m4a` (`.m4a` is already allowed).

**Verify:** `node --test rust/nd-gateway/tests/mic_core.js`; `cd rust && cargo test -p nd-gateway --test live_recording`.

**Risks/Rollback:** a browser that rejects `audioBitsPerSecond` or `mimeType` gets the no-options retry. A deviceId that went stale gets the one retry without it, with
a warning. Revert to roll back; the prefs key is new, so nothing to migrate.

**Depends on:** MIC-03.

### MIC-05 The Microphone panel: device picker, preset, what was actually opened; in Settings and in every mic button's menu (M)
Status: DONE 4f9e0309

**Problem/evidence:** there is no place to choose a device or to see what the browser opened (section 1.3).

**Change:**
* New `static/js/nd-mic-panel.js` (browser glue, loaded from `base.html` after `nd-mic-core.js`) with `window.ndMicPanel = {open(anchorEl), mount(containerEl)}`.
  It renders:
  * **Microphone**: a `<select>` of the audio inputs by label. Before permission it shows one "Allow microphone to list devices" button, which calls
    `getUserMedia({audio:true})`, stops the tracks and lists again. The choice is saved with `writePrefs` as `{deviceId, label, groupId}`; deviceIds change, so labels are
    the key. A `devicechange` listener refreshes the list.
  * **Preset**: a `<select>` of the three presets plus "Custom" (three checkboxes EC/NS/AGC and a bitrate select).
  * **What the browser opened** (after "Test" or while a recording runs): `track.label`, `getSettings()` `sampleRate`, `channelCount`, EC/NS/AGC as applied, and the
    MIC-03 quality class once known. Warn in red when `isWrongDevice`.
  * **Live meter** (the MIC-07 meter component) while the panel's test stream is open. Closing the panel stops the stream.
  * A short help text: "A Bluetooth speakerphone switches to call quality while its microphone is on, and so does music played through it. On iPhone and iPad the
    browser always uses the system microphone (choose it in Control Centre)." **Mark the iOS sentence as unverified** in a code comment.
* `assets/templates/settings.html`: a new section `<h2 id="mic-settings">🎙 Microphone</h2>` (put it before "Unsloth Studio server", `:312`) holding
  `<div id="mic-panel-mount"></div>` and `ndMicPanel.mount(...)`. It is per browser, so it is shown to every signed-in user who can reach Settings. If the Settings page is GM-only,
  also make the panel reachable from the mic buttons.
* Every mic button gets a small "⚙" next to it that calls `ndMicPanel.open(btn)` (a popover using the existing `nd-modal.js` if it fits, else a positioned `<div>`):
  `ai_chat/_tab_chat.html:177-179`, `entities/detail.html:524`, `sessions/detail.html` (the live panel controls, `:346`), the audio-recap mic in `session-detail-common.js`
  (find `mic-record-btn` in its template), and the Speech tab (`sp-mic-btn`).

**Tests:**
* Node: none (DOM only). The pure parts are in MIC-03.
* Browser (MIC-06): `mic_device.test.js` covers choose, reload, remembered by label and opened.
* Rust: `rust/nd-gateway/tests/mic_pages.rs` (new): `settings_page_has_the_microphone_section` (GET `/settings` as the GM contains `id="mic-settings"` and
  `nd-mic-panel.js`); `session_page_has_the_mic_label_slot` (GET `/sessions/701` contains `id="live-mic-label"`).

**Verify:** `cd rust && cargo test -p nd-gateway --test mic_pages`; the browser test from MIC-06.

**Risks/Rollback:** layout on phones (check at 390 px in MIC-26). Revert to roll back.

**Depends on:** MIC-03, MIC-04.

### MIC-06 Browser test harness: real Chromium, fake microphones, a mock Studio, the real gateway binary (M)
Status: DONE 0966cc51

**Problem/evidence:** recording, meters, silence and uploads can only be proven in a browser. The fake-device flags work here (section 1.5).

**Change:** new folder `rust/nd-gateway/tests/browser/`, which CI does not run (its glob is `tests/*.js`):
* `wav.js`: `makeWav(spec, {sampleRate: 48000})` → a Buffer with a 16-bit mono PCM WAV. `spec` is a list of parts:
  * `{silence: s}`: digital zeros;
  * `{noise: s, db: -60}`;
  * `{speech: s, f0: 140, maxHz: 7000, db: -18}`: "speech-like" tone bursts (harmonics of f0 up to maxHz, amplitude-modulated at 4 Hz with 150 ms gaps every 450 ms);
  * `{clip: s}`: the same bursts at 1.4 × full scale, hard-clipped to ±1.
  Keep it pure and deterministic (a seeded LCG for the noise).
* `harness.js`:
  * `findPlaywright()`: `require('playwright')`, else `require('/opt/node-tools/node_modules/playwright')`, else `null` (→ the tests `skip`).
  * `findGateway()`: `process.env.ND_GATEWAY_BIN`, else `rust/target/debug/nd-gateway`, else `rust/target/release/nd-gateway`, else `null` (→ `skip`).
  * `startMockStudio(script)`: a Node `http` server. `POST /v1/audio/transcriptions` reads the multipart body, records `{model, bytes, fields}` in `calls`, and answers
    `script(call)` or `{"text": "segment " + calls.length}`. It also answers `/v1/models` with `{"data":[{"id":"m"}]}`.
  * `startGateway({studioUrl})`: makes a temp dir and spawns the binary with `ND_PYTHON_FREE=1`, `DB_PATH=<tmp>/world.db`, `ND_ACCEL_ROOT=<tmp>`, `ND_STATIC_DIR=<repo>/static`,
    `ND_TEMPLATES_DIR=<repo>/assets/templates`, `ND_BUNDLED_MAPS_DIR=<repo>/assets/maps`, `ND_GATEWAY_LISTEN=127.0.0.1:<free port>`,
    `ND_RUST_ROUTES=login,dice_roll,live,pages,writes,ai,mcp,fans,auth`, `SECRET_KEY=test`, `GM_EMAIL=gm@e2e.local`, `GM_PASSWORD=gm-e2e-12345`,
    `ND_PBKDF2_ITERATIONS=1000`, `UNSLOTH_URL=<studioUrl>`, `UNSLOTH_API_KEY=k`. It polls `GET /health` until 200 (20 s), then opens the DB with
    `require('node:sqlite').DatabaseSync` and inserts `game_sessions (id 701, world_id 1, session_num 1, title 'Mic test')`. If `app_settings` exists, also set `llm_url`/`llm_api_key`
    there, so it does not depend on which source the gateway prefers. Returns `{base, dir, stop()}`.
  * `launch(wavPath, {noloop})`: `chromium.launch({args: ['--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream', '--use-file-for-fake-audio-capture=' + wavPath + (noloop ? '%noloop' : ''), '--autoplay-policy=no-user-gesture-required']})`
    with `PLAYWRIGHT_BROWSERS_PATH=/opt/pw-browsers` when that folder exists.
  * `login(page, base)`: POST `/api/login` through `page.request` (JSON), so the page context has the cookie.
  * `tune(page, obj)`: `page.addInitScript(o => { window.__ndMicTuning = o; }, obj)`.
  * `simulateUnplug(page)`: in the page, stop and dispatch `ended` on every track recorded by an init-script wrapper of `getUserMedia` (`window.__ndTracks`).
* `mic_device.test.js` (first scenarios, written in this item):
  * `test('the panel lists the fake inputs and remembers the choice by label')`: open `/settings#mic-settings`, allow, choose "Fake Audio Input 2", reload, and expect the
    select to show "Fake Audio Input 2".
  * `test('the live recorder opens the chosen device and shows its label')`: on `/sessions/701`, start recording → `#live-mic-label` contains "Fake Audio Input 2"; stop.
* Add `rust/nd-gateway/tests/browser/README.md`? **No:** put the run instructions as a comment block at the top of `harness.js` instead (no new docs file).

**Tests:** the scenarios above. `wav.js` also gets a tiny Node test `rust/nd-gateway/tests/mic_wav.js` (CI-safe, no Playwright): `test('makeWav writes a valid header and the
right length')` (RIFF/WAVE, 16-bit, 48 kHz, samples = seconds × rate) and `test('silence parts are exact zeros')`.

**Verify:**
```
df -h /                                   # need > 5 GB free; see rule 5
cd rust && cargo build -p nd-gateway --bin nd-gateway && cd ..
node --test rust/nd-gateway/tests/mic_wav.js
NODE_PATH=/opt/node-tools/node_modules PLAYWRIGHT_BROWSERS_PATH=/opt/pw-browsers node --test rust/nd-gateway/tests/browser/mic_device.test.js
```

**Risks/Rollback:** the debug build costs time and disk (see rule 5). If the gateway does not start in the harness, record the stderr in the commit message, keep
`wav.js` and its Node test, mark the browser part SKIPPED, and later items then skip only their browser scenarios.

**Depends on:** MIC-05 (for the scenarios; `wav.js` has no dependency).

### MIC-07 Meter v2: dBFS, peak hold, clipping, too quiet and a live quality readout (S)
Status: DONE 15103f43

**Problem/evidence:** the meter is a bare bar (`session-detail.js:750-777`). Clipping, a too-quiet far end of the table and narrow-band audio are invisible.

**Change:**
* `static/js/nd-mic-panel.js`: export `ndMicPanel.meter(stream, el, onEvent)` → `{stop()}`. It uses one shared `AudioContext` (reuse the existing `_liveAudioCtx` pattern), an
  `AnalyserNode` (fftSize 2048), the MIC-03 `createLevelTracker` and `createBandwidthEstimator`, and redraws at 10 Hz. It shows a bar with a peak-hold tick, `-NN dB`,
  and badges: "CLIPPING: move the mic away or turn its gain down", "Too quiet: speakers far from the mic?", and the `describeQuality` short text once known.
  `onEvent({type: 'clipping'|'tooQuiet'|'digitalSilence'|'quality'|'qualityDrop', …})` fires on changes only.
  `qualityDrop` is narrowband after a wide or full reading: probably a Bluetooth profile switch.
* `static/js/session-detail.js` `liveStartMeter`: replace the inline meter with `ndMicPanel.meter(_liveMicStream, document.getElementById('live-level'), liveOnMeterEvent)`. Keep the
  existing `createSilenceMonitor` call (it stays the quiet-room watchdog). `liveOnMeterEvent` shows clipping/tooQuiet in `#live-mic-warning`, and raises
  `liveRaiseAlert` for `qualityDrop` ("⚠ The microphone dropped to phone-call quality. A Bluetooth device switched to hands-free mode, or another device took over.",
  `{beep: false}`). It also remembers the latest quality and peak/noise readings in `_liveSegStats` for MIC-14.
* `sessions/detail.html` `:358`: widen `#live-level` and add `<span id="live-quality">`.

**Tests:**
* Node: covered by MIC-03.
* Browser `rust/nd-gateway/tests/browser/mic_meter.test.js`:
  * `test('narrow-band audio reads as phone-call quality')`: WAV `[{speech: 8, maxHz: 3400}]` → within 6 s `#live-quality` contains "Phone-call".
  * `test('full-band audio reads as full quality')`: `maxHz: 15000` → "Full quality".
  * `test('clipped bursts show the clipping badge')`: `[{clip: 4}]` → the badge appears.
  Open the meter through the Settings panel "Test" so no recording or upload is needed. Set the preset to `studio` first (processing off), so AGC/NS do not reshape the spectrum.

**Verify:** `NODE_PATH=/opt/node-tools/node_modules PLAYWRIGHT_BROWSERS_PATH=/opt/pw-browsers node --test rust/nd-gateway/tests/browser/mic_meter.test.js`.

**Risks/Rollback:** Chromium's resampling or its fake-device path may smear the spectrum. If the 3.4 kHz case does not read narrow, widen the classifier margin
(MIC-03 `DEFAULTS.bandMarginDb`) in steps of 5 dB, no more than twice. Otherwise SKIP only the bandwidth scenario and note it. Revert to roll back.

**Depends on:** MIC-03, MIC-05, MIC-06.

### MIC-08 Device loss: reconnect to the same device, notice a fallback, count mute as lost time, detect digital silence fast (M)
Status: DONE 0cac3546

**Problem/evidence:** B6, B7.

**Change (`static/js/session-detail.js`):**
* `liveHandleMicFailure`: each attempt calls `ndMicOpen({requireLabel: _liveMicInfo.label})`. In `ndMicOpen`, `requireLabel` means: when `matchDevice` finds no device with that
  label, **do not open the default**. Throw a `DeviceMissingError`, so the ladder keeps waiting for the real device. After **3 minutes** without it, open the default
  once with `liveRaiseAlert('⚠ "<label>" did not come back: recording from "<fallback label>" instead. Check the Bluetooth device.')`, and keep checking every 15 s (on
  `devicechange` too) whether the chosen device is back. When it is, offer a "Switch back" button in the alert. Do not switch automatically mid-segment: switching
  restarts the segment chain (stop the current recorder, wait for its onStop, then swap the stream; reuse the generation logic of `segStream`).
* `navigator.mediaDevices.ondevicechange` while recording: if the opened track's device is no longer listed, treat it like `ended` (call `liveHandleMicFailure`).
* `liveWatchMicTracks`:
  * `onmute` starts a mute clock and shows the existing warning. `onunmute` pushes `{at, seconds, kind: 'muted'}` to `_liveGaps` when the mute lasted ≥ 5 s.
  * Every gap gets a `kind`: `'paused' | 'mic-lost' | 'muted' | 'digital-silence'`.
* The digital silence watchdog: in `liveOnMeterEvent`, on `digitalSilence` (MIC-03, every sample exactly 0 for `digitalSilenceSec`, default 8 s), raise
  `liveRaiseAlert('⚠ The microphone is sending pure digital silence: muted on the device, or the wrong input. Nothing useful is being recorded.', {beep: true})`. Count it
  as a `digital-silence` gap until real samples return.
* Remember each segment's gap total and kind in `_liveSegStats.gapBeforeMs` / `gapKinds` (sent to the server in MIC-13/18).

**Tests:**
* `rust/nd-gateway/tests/mic_core.js`: `test('digital silence triggers after the configured seconds, a quiet room does not')`: frames with `rms: 0.0005` and `zeros: false` for 60 s
  → no digitalSilence; `zeros: true` for 9 s → digitalSilence.
* Browser `rust/nd-gateway/tests/browser/mic_dropout.test.js` (with `tune(page, {digitalSilenceSec: 2, chunkSeconds: 5, fallbackAfterSec: 4})`; the code reads those three from
  `__ndMicTuning`):
  * `test('an ended track reconnects to the same device and logs a gap')`: start recording on "Fake Audio Input 2", `simulateUnplug`, then expect "microphone is back" in `#live-alert`
    within 10 s and `#live-mic-label` still "Fake Audio Input 2".
  * `test('a device that does not come back falls back with a loud warning')`: an init script makes `enumerateDevices` hide "Fake Audio Input 2" after unplug →
    the alert contains "did not come back" and `#live-mic-label` shows another fake device.
  * `test('digital silence raises the alert')`: WAV `[{speech: 2}, {silence: 6}]` with `noloop` → the alert contains "digital silence".

**Verify:** `node --test rust/nd-gateway/tests/mic_core.js`; the browser command with `mic_dropout.test.js`.

**Risks/Rollback:** a device whose label changes after a reconnect ("Headset (2)") falls into the fuzzy match. If not even fuzzy, the 3-minute fallback still records. Revert to roll back.

**Depends on:** MIC-04, MIC-07 (the meter events), MIC-06 (browser part).

### MIC-09 Gap detection by the audio clock, and an honest background-tab status (S)
Status: DONE a7b1d36d

**Problem/evidence:** B8. Plus the Wake Lock can fail silently (`:1273-1277`).

**Change:**
* `static/js/live-health.js`: add the pure `detectPauseByAudio(lastBeatMs, nowMs, lastAudioSec, nowAudioSec, graceMs)` → a pause only when the wall gap > grace **and** the audio clock
  (the `AudioContext.currentTime` of the running meter context) advanced less than 50% of the wall gap. With no audio clock (null), fall back to `detectPause`.
  Export it in `ndLiveHealth`.
* `session-detail.js` `liveBeat`: pass `_liveAudioCtx ? _liveAudioCtx.currentTime : null`. When the context is `suspended` while recording, call `resume()` and log it.
* Wake Lock: show "🔆 screen kept awake" or "screen may sleep (browser refused)" in `#live-mic-label`'s title/tooltip. On `visibilitychange` to hidden while recording, show
  once: "This tab is in the background. Phones may stop the microphone; keep nd-world in front." (the iOS/Android behaviour is unverified; say "may").

**Tests:** `rust/nd-gateway/tests/live_health.js`: `test('a throttled tab whose audio clock kept running is not a pause')` (wall gap 60 s, audio advanced 59 s → not paused);
`test('a suspended computer is a pause')` (wall 60 s, audio advanced 0.5 s → paused 60); `test('no audio clock falls back to the wall clock')`.

**Verify:** `node --test rust/nd-gateway/tests/live_health.js`.

**Risks/Rollback:** if the meter's AudioContext itself is suspended by the browser, the audio clock stops, which correctly reads as a pause. Revert to roll back.

**Depends on:** MIC-01.

### MIC-10 Raw recordings for session editors only, in-browser playback (Range), and a pre-flight check that works (S)
Status: DONE 31fcadb2

**Problem/evidence:** B2, B3, B4.

**Change:**
* `edits/ai_attach.rs` `live_audio_list` (`:634-650`) and `apis.rs` `live_audio_download` (`:3120-3159`): replace `session_view_gate` with the session editor check
  (`edit_level(&p, &world, "sessions") == Some(true)`, the world read from the session row). Anyone else gets `crate::idpages::refusal(404)`, the same answer as a missing
  session, so the endpoint does not reveal that audio exists.
* `apis.rs` `live_audio_download`: when `crate::config::python_free()`, do **not** return `None` for Range or conditional headers (`:3122-3124`). `files::send` already handles
  Range, If-Range and 304 (`files.rs:94-109`). Keep the decline next to Python (non-Python-free).
* `GET /api/sessions/{id}/live-transcript/check` when a key is set, in the Python-free image: move it to an async handler in `mic.rs` (wire it before the `apis::get` call
  in `lib.rs:1291`, method GET, path match). It reuses `studio.rs` `tone_wav()` (make it `pub(crate)`) and `crate::stt::stt_call_pub` with a 25 s timeout, and answers
  `{"ok": true}` or `{"ok": false, "message": <Studio's message>, "model": …}`. A timeout answers `{"ok": false, "message": "Studio did not answer within 25 s; it may still be loading the speech model."}`.
  Keep the existing no-key answer.

**Tests:** `rust/nd-gateway/tests/live_recording.rs` (extend):
* `raw_audio_is_for_session_editors_only`: save one segment, then as a **player** with sessions view access (`common::add_user(.., "player")`; set
  `worlds.section_access_json` so players can view sessions, copying an existing test's shape: `grep -rn section_access_json rust/nd-gateway/tests`) →
  `/live-audio` 404 and `/live-audio/download` 404. As the GM → 200.
* `the_download_answers_a_range`: header `Range: bytes=0-3` → 206 with 4 bytes and a `content-range` header.
* `the_check_reports_a_missing_model`: the mock answers 409 `{"error":{"message":"STT model 'small' is not downloaded"}}` → `ok == false`, and the message contains "not downloaded". A mock 200 → `ok == true`.

**Verify:** `cd rust && cargo test -p nd-gateway --test live_recording`.

**Risks/Rollback:** an assistant who could download before may now be refused if their sessions level is view-only. That is intended (G: GM-only audio). Revert to roll back.

**Depends on:** MIC-01, MIC-02 (the `mic.rs` module).

### MIC-11 Pre-session mic test: level, clipping, noise floor, quality, and a 5-second A/B of presets with the STT result (M)
Status: DONE da86f43e

**Problem/evidence:** nothing lets the GM check the setup before the table starts. Which preset suits the M0 Plus is unknown (section 2.2).

**Change:**
* `static/js/nd-mic-panel.js`: a "🧪 Test microphone" button in the panel.
  * **Step 1 (10 s, no upload):** open with the current preset and show the meter. Report the noise floor (dBFS), peak, clipping, quality class, label and settings as a short
    checklist with ✔/⚠. Use the pure `summarizeMicTest(readings)` → `{items: [{ok, text}]}`, added to `nd-mic-core.js`.
  * **Step 2 (optional) "A/B presets":** for each of `laptop`, `speakerphone`, `studio`, reopen the stream with that preset, record 5 s (`ndMicRecorder`), and POST to
    `/api/stt/transcribe`. Show a table: preset, the text, the seconds Studio took, the peak/noise readings. The user picks the winner → `writePrefs({preset})`.
    Tell the user to read the same sentence each time; prefill the sentence from MIC-17's vocabulary when it exists, else a fixed fantasy sentence.
  * Nothing is stored on the server (the transcribe route stores nothing).
* `sessions/detail.html`: a "🧪 Test mic" link next to Start Recording that opens the panel at the test.

**Tests:**
* `rust/nd-gateway/tests/mic_core.js`: `test('the mic test summary flags a high noise floor, clipping and phone-call quality')`.
* Browser `rust/nd-gateway/tests/browser/mic_test.test.js`: `test('the A/B test transcribes three clips through the mock')`: the mock answers `"preset text " + n` → the table has 3 rows, and the mock
  saw 3 calls with model "small". Tune the clip length to 1 s with `__ndMicTuning.abSeconds = 1`.

**Verify:** `node --test rust/nd-gateway/tests/mic_core.js`; the browser command with `mic_test.test.js`.

**Risks/Rollback:** three STT calls on a cold Studio can take long. Show "Studio may need a minute to load the speech model" after 10 s. Revert to roll back.

**Depends on:** MIC-02, MIC-05, MIC-07.

---

### Phase 2: capture and STT quality, storage, upload resilience

### MIC-12 Store first, transcribe later: a server-side segment store and a transcription queue that survives the page closing (L)
Status: DONE 273e176f

**Problem/evidence:** B11, B12, B13.

**Change:** new module `rust/nd-gateway/src/live_segments.rs` (`handles` / `serve`, wired in `lib.rs`).
* **Schema** (idempotent, in a new `pub(crate) fn ensure_live_segments(db)` in `startup.rs` called next to `ensure_session_room` (`startup.rs:64`, `:1494`) and at the top of
  every route, like `campaign_summary`):
  ```sql
  CREATE TABLE IF NOT EXISTS live_segments (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    world_id INTEGER NOT NULL, game_session_id INTEGER NOT NULL,
    recording_id TEXT NOT NULL, seg_index INTEGER NOT NULL,
    started_at_ms INTEGER NOT NULL DEFAULT 0,      -- client epoch ms when the segment began
    duration_ms INTEGER NOT NULL DEFAULT 0,
    audio_rel TEXT NOT NULL DEFAULT '',            -- live/<sid>/<rid>/<idx:06>.<ext>; '' once deleted
    audio_bytes INTEGER NOT NULL DEFAULT 0,
    keep_audio INTEGER NOT NULL DEFAULT 1,         -- 0: delete the file once transcribed ("Save raw audio" off)
    status TEXT NOT NULL DEFAULT 'stored',         -- stored | transcribing | done | silent | failed
    attempts INTEGER NOT NULL DEFAULT 0,
    text TEXT NOT NULL DEFAULT '', error TEXT NOT NULL DEFAULT '',
    model TEXT NOT NULL DEFAULT '',                -- '' = the configured stt_model; set by a re-transcribe
    stats_json TEXT NOT NULL DEFAULT '{}',         -- from the client: speech_ratio, peak_db, noise_db, quality, label, preset, gap_before_ms, gap_kinds, silent
    meta_json TEXT NOT NULL DEFAULT '{}',          -- speaker, kind, kind_source (MIC-22/24), flags (MIC-18)
    created_at INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL DEFAULT 0,
    UNIQUE(game_session_id, recording_id, seg_index));
  CREATE INDEX IF NOT EXISTS ix_live_segments_queue ON live_segments(status, game_session_id, recording_id, seg_index);
  ```
* **Routes** (session editor only; every query scoped by `game_session_id` and its `world_id`):
  * `POST /api/sessions/{sid}/live/segments`: multipart `file` plus `recording_id` (32 hex), `segment_index` (≥ 0), `started_at_ms`, `duration_ms`, `keep_audio` ("1"/""),
    and `stats` (a JSON object, at most 4 KB, unknown keys dropped). Steps:
    1. Extension allow-list `LIVE_AUDIO_EXTS` (make it `pub(crate)` in `ai.rs`); size ≤ `MAX_LIVE_CHUNK_BYTES` (25 MiB).
    2. **Free-space guard:** `crate::disk::free_bytes(uploads)` must be at least `len + reserve_bytes()`, else **507**
       `"Not enough free disk space to store this recording segment (ND_MIN_FREE_MB=<n>). It is kept in your browser; free some space and it will be sent again."`.
    3. If a row with that key exists and its status is `done`/`silent`/`transcribing`, answer 200 `{"stored": true, "status": <status>, "duplicate": true}` without writing.
    4. Otherwise write the file (always, even with keep_audio off, until it is transcribed), upsert the row with status `stored`, add the rel path to
       `game_sessions.live_audio_files_json` when `keep_audio` (so the existing download keeps working), `kick(cfg)` the worker, and answer
       `{"stored": true, "status": "stored", "waiting": <stored+transcribing count for the session>}`.
  * `GET /api/sessions/{sid}/live/status?since=<updated_at>` → `{"segments": [{recording_id, index, status, text, error, duration_ms, started_at_ms, updated_at}], "transcript": <game_sessions.live_transcript>,
    "waiting": n, "failed": n, "now": <server secs>}`. Only rows with `updated_at > since` are sent.
  * `POST /api/sessions/{sid}/live/segments/retry` `{recording_id?, index?}`: failed → stored (all failed of the session when no key is given); `kick`.
* **Worker** (`pub fn kick(cfg: Arc<Config>)`): a single task guarded by an `AtomicBool`. Loop:
  1. Take the next `stored` row: `ORDER BY game_session_id, (SELECT MIN(started_at_ms) FROM live_segments s2 WHERE s2.recording_id = live_segments.recording_id), seg_index`.
  2. Set it to `transcribing`.
  3. Take the **same** `live_stt_lock()` as the old route (make it `pub(crate)` in `ai.rs`), so live STT stays one call at a time.
  4. `crate::stt::one_file(&backend, &abs_path, model_or_default)`.
  5. **Ok:** `status = done`, `text = collapse_repeats(text).trim()`, then commit the text (below). If `keep_audio == 0`, delete the file and set `audio_rel = ''`.
     **Retryable error:** back to `stored`, `attempts += 1`, sleep `min(60, 5 × 2^min(attempts-1, 4))` s; after 20 retryable attempts → `failed`.
     **Other error:** `failed` with `error`.
  6. Stop when no `stored` row is left.
  The backend is read with `crate::ai::backend(&db)`. With no backend, leave the rows `stored` and stop (a later upload or a retry kicks it again).
* **Commit, in order:** append a segment's text to `game_sessions.live_transcript` only when every earlier `seg_index` of the same recording is terminal (done/silent/failed).
  After a commit, also commit any later segments that became eligible. Use the old separator for now (a space; MIC-18 changes the format) and push the key
  `"<rid>:<idx>"` into `live_transcript_segments_json`, so the old append route's idempotency stays coherent.
* **Sweep at start-up:** `pub(crate) fn sweep(db) -> usize` (rows `transcribing` → `stored`), called next to `campaign_summary::sweep` in `startup.rs:1840`. `kick` is called after the
  router starts: find where background jobs start in `main.rs` (`ai_jobs` near `:59`) and call `nd_gateway::live_segments::kick(cfg.clone())` there.
* `edits/sessions.rs` `session_live_clear`: also `DELETE FROM live_segments WHERE game_session_id = ?` (audio files stay listed, as today).
* The old `/live-transcript/append`: add the same free-space guard before writing (B12). Nothing else changes, so old cached pages still work.

**Tests:** `rust/nd-gateway/tests/live_segments.rs` (new; a mock Studio that answers `"seg <index from the filename>"` and can be switched to 503):
* `a_stored_segment_is_transcribed_after_the_upload_returns`: POST → 200 `stored`; poll `/live/status` until done (≤ 5 s) → the transcript contains the text.
* `segments_commit_in_index_order_even_when_uploaded_out_of_order`: upload index 1, then 0 → the transcript is "seg 0 seg 1".
* `a_duplicate_upload_is_harmless`: the same key twice → the second has `duplicate: true` and the mock is called once.
* `studio_down_keeps_segments_stored_then_transcribes`: mock 503 for the first two calls → the status ends `done` and `attempts == 2`. Make the backoff configurable
  through the `ND_LIVE_RETRY_BASE_MS` env (default 5000) and set it to 10 in the test.
* `a_bad_model_fails_the_segment_with_the_reason`: mock 409 → `failed`, and the error contains Studio's message; then `/retry` with the mock fixed → done.
* `keep_audio_off_deletes_the_file_after_transcription`.
* `the_disk_guard_refuses_with_507`: `ND_MIN_FREE_MB=99999999` → 507 whose text contains "free disk space" (copy `tests/disk_guard.rs`; restore the env afterwards).
* `a_player_gets_404_and_another_worlds_session_is_refused`.
* `restart_sweep_requeues_transcribing_rows`: insert a `transcribing` row, call `nd_gateway::live_segments::sweep` → `stored`.
* lib test in `live_segments.rs`: `#[test] fn commit_waits_for_earlier_segments()` on an in-memory DB.

**Verify:** `cd rust && cargo test -p nd-gateway --test live_segments`; `cd rust && cargo test -p nd-gateway --lib live_segments::`; `cd rust && cargo test -p nd-gateway --test live_recording`.

**Risks/Rollback:** a background worker in the gateway is a new long-lived task. It is bounded (one at a time, stops when idle). Two transcribers (the old route and the
worker) share the lock. Schema changes are additive. To roll back, revert; the table stays harmless.

**Depends on:** MIC-01, MIC-10 (the module layout and the async route wiring it established).

### MIC-13 The live recorder uploads to the store; "safe on the server, you can close this tab"; server-side failed-segment recovery (M)
Status: DONE b0a87ada

**Problem/evidence:** B13. The client still waits for Studio per upload.

**Change (`static/js/session-detail.js`, `static/js/live-health.js`):**
* `liveProcessQueue`: POST to `/api/sessions/${SESSION_ID}/live/segments` with the File plus `recording_id`, `segment_index`, `started_at_ms` (stamp `segFile.ndStartedAt = segStartedAt`
  at capture), `duration_ms`, `keep_audio`, and `stats` (`JSON.stringify(segFile.ndStats || {})`). A 200 counts as **stored**: remove the IndexedDB copy and add to
  `_liveStoredSeconds`. A 507 counts as `park` with the server's message (the chunk stays in IndexedDB). Keep the existing wait/park/retry ladder for everything else.
  If the very first upload of the page answers **404 or 501**, set `_liveUseLegacy = true` and use the old `/live-transcript/append` for the rest of the page's life (an old server).
* A status poller: every 4 s while recording or while anything is waiting on the server (and every 15 s while hidden), GET `/live/status?since=`. It updates
  `_liveDoneSeconds` from `done`/`silent` segments, shows `transcript`, and lists `failed` segments with the server's `error` and a "Retry on the server" button
  (POST `/live/segments/retry`).
* `ndLiveHealth.summarize`: add `serverWaitingSec` and `serverWaitingChunks`. When nothing is waiting *in the browser* but the server is still transcribing, say:
  "✔ All recorded audio is safe on the server: <clock> still to transcribe (about <eta>). You can close this tab." (level `busy`, not `warn`).
* The `beforeunload` guard (`:1487+`): warn only while chunks are still in the browser (not for server-side work).
* `liveRecoverUnsent` (IndexedDB leftovers) is unchanged except that it uses the new upload.

**Tests:**
* `rust/nd-gateway/tests/live_health.js`: `test('after stop, server-side work alone says safe and closable')`; `test('browser-held chunks still say keep the page open')`.
* Browser `rust/nd-gateway/tests/browser/mic_live.test.js` (`tune({chunkSeconds: 4})`, WAV `[{speech: 3}, {silence: 1}]` looping):
  * `test('a live recording stores segments and the transcript fills from the server')`: record 10 s, stop → within 15 s `#live-transcript-text` contains "segment 1", and the
    status line says "safe on the server" or "saved".
  * `test('closing the tab after stop loses nothing')`: the mock delays each answer by 3 s; record 9 s, stop, wait for the "safe on the server" text, close the page. Then, in Node,
    poll the DB (node:sqlite) until every `live_segments` row is `done` (≤ 20 s).

**Verify:** `node --test rust/nd-gateway/tests/live_health.js`; the browser command with `mic_live.test.js`; `cd rust && cargo test -p nd-gateway --test live_segments`.

**Risks/Rollback:** behaviour visible to the GM changes (the status words). The legacy fallback keeps an old server working. Revert to roll back.

**Depends on:** MIC-12; MIC-06 (browser part).

### MIC-14 Pause-aware cutting with a cheap browser VAD, and per-segment speech stats (M)
Status: DONE ff506008

**Problem/evidence:** B9.

**Change:**
* `nd-mic-core.js`:
  * `createVad({noiseFloorDb})` with `push({rmsDb, now})` → `{speaking, silentForMs, voicedRatio}`. The threshold is `max(noiseFloorDb + 8, -50)` dBFS, with a 300 ms hangover.
  * `planCut({elapsedMs, targetMs, silentForMs, minPauseMs: 500, maxOverrunMs: 20000})` → `'continue' | 'cut'`: cut once `elapsedMs ≥ targetMs` and `silentForMs ≥ minPauseMs`, or at
    `targetMs + maxOverrunMs`.
  * `segmentStats(acc)` → `{speech_ratio, peak_db, noise_db, clipped_ratio, quality, label, preset, silent}`, where `silent = speech_ratio < 0.02 && peak_db < -45`.
* `session-detail.js` `liveStartSegment`: replace the single `setTimeout(stop, liveChunkSeconds()*1000)` with a 100 ms check driven by the meter tick (or a
  `setInterval(…, 100)` when there is no meter). It calls `planCut` and stops the recorder on `'cut'`. Accumulate VAD and level stats per segment into
  `segFile.ndStats` (with MIC-08's `gapBeforeMs`/`gapKinds`).
* Keep the chunk length select. Its meaning is now "target length; the cut waits for a pause (at most 20 s more)"; update its `title` text.

**Tests:** `rust/nd-gateway/tests/mic_core.js`: `test('the cut waits for a pause after the target')`, `test('the cut is forced after the overrun')`,
`test('vad threshold follows the noise floor')`, `test('a silent segment is flagged, a quiet speaker is not')`.
Browser: extend `mic_live.test.js` with `test('segments end in pauses')`: WAV with speech bursts of 3.5 s and 0.8 s pauses and a target of 4 s → every uploaded segment's `duration_ms`
(from the DB) is ≥ 4000 and < 24000, and the mock saw at least 2 calls.

**Verify:** `node --test rust/nd-gateway/tests/mic_core.js`; the browser command with `mic_live.test.js`.

**Risks/Rollback:** a noisy room with no pauses gives the hard cut, the same as today. Revert to roll back.

**Depends on:** MIC-07, MIC-13.

### MIC-15 Silent segments skip the GPU; known hallucination phrases are flagged (S)
Status: DONE dedfac86

**Problem/evidence:** B10.

**Change (`rust/nd-gateway/src/live_segments.rs`, `stt.rs`):**
* Worker: when `stats.silent == true`, run `ffmpeg -hide_banner -nostats -i <file> -af volumedetect -f null -` and parse `max_volume: -NN.N dB` from stderr
  (a new `pub async fn max_volume_db(path) -> Option<f64>` in `stt.rs`). If it is ≤ -45 dB, set status `silent` with no STT call. If ffmpeg fails or the level is louder,
  transcribe as usual (never trust the client alone).
* `stt.rs`: `pub const HALLUCINATION_PHRASES: &[&str]` (a short list of well-known Whisper outputs on silence or music; normalise by lower-casing and stripping punctuation):
  "редактор субтитров", "субтитры сделал", "субтитры создавал", "продолжение следует", "спасибо за просмотр", "thank you for watching", "thanks for watching",
  "subtitles by the amara.org community", "untertitel im auftrag des zdf", "sous-titrage st' 501". Add `pub fn hallucination_only(text) -> bool`: true when, after removing every
  listed phrase, fewer than 3 letters remain.
* Worker: when `hallucination_only(text)` and `speech_ratio < 0.2`, store `text = ''`, put the raw text in `meta.raw_text` and the flag `hallucination_removed`. When
  `hallucination_only(text)` and the segment had speech, keep the text and add the flag `hallucination_suspect` only (MIC-18 shows it).

**Tests:**
* `stt.rs` lib tests: `#[test] fn hallucination_only_spots_the_classic_phrases()` ("Редактор субтитров А.Семкин Корректор А.Егорова" → true; "Thanks for watching!" → true;
  "The goblin thanks you for watching the gate" → false).
* `rust/nd-gateway/tests/live_segments.rs`: `a_silent_segment_is_not_sent_to_studio`: generate a 2 s silent WAV in the test (write the RIFF header by hand) with `stats {"silent":true}` →
  status `silent`, mock calls 0. `a_client_claim_of_silence_is_checked`: a loud tone WAV (a sine at 0.5 amplitude) with `silent: true` → transcribed (1 call).
  `a_hallucination_on_quiet_audio_is_removed_but_kept_in_meta`.

**Verify:** `cd rust && cargo test -p nd-gateway --lib stt::`; `cd rust && cargo test -p nd-gateway --test live_segments`.

**Risks/Rollback:** dropping real speech that happens to say "thanks for watching" is unlikely and only happens on mostly silent audio; the raw text is kept. Revert to roll back.

**Depends on:** MIC-12, MIC-14.

### MIC-16 Studio STT capability probe, and a per-world language setting (M)
Status: DONE 093ab033

**Problem/evidence:** only `model` and `file` are sent (`stt.rs:163-167`). Studio may accept `language`, `prompt`, `temperature` and `response_format`, but this is **not verified**.
Short chunks auto-detect the wrong language.

**Change:**
* `stt.rs`: `pub struct SttOptions { language: Option<String>, prompt: Option<String>, verbose: bool }`. Add `pub async fn one_file_with(b, path, model, &SttOptions)` and thread the options
  through `send_parts` → `stt_call`, which appends the fields to the multipart body only when set. `response_format=verbose_json` is sent only when `verbose`.
  Parse `segments[].start/end/text` when present and return them alongside the text (a `SttResult { text, segments: Option<Vec<(f64, f64, String)>> }`). Keep `one_file`
  as a wrapper with default options, so other callers are unchanged.
* `mic.rs`:
  * `POST /api/stt/capabilities/probe` (GM): with `tone_wav()`, call Studio five times: baseline; `+response_format=verbose_json`; `+language=en`; `+prompt=Test`; `+temperature=0`.
    A field counts as **accepted** when that call is 2xx. `verbose_json` counts as **supported** only when the answer has a `segments` array.
    Store `{model, accepted: {language, prompt, temperature}, verbose, probed_at}` in `nd_prefs` under `stt_caps:<model>`.
    **Show "accepted (whether Studio uses it is not verified)"**: an OpenAI-style server may silently ignore unknown form fields.
  * `GET /api/stt/capabilities` → the stored value for the current model, or `{probed: false}`.
  * `GET|POST /api/stt/settings` (GM, active world): `{language: "" | ISO code, vocabulary: bool, extra_terms: string ≤ 2000}`, stored in a new table
    `stt_world_settings(world_id INTEGER PRIMARY KEY, language TEXT NOT NULL DEFAULT '', vocabulary INTEGER NOT NULL DEFAULT 0, extra_terms TEXT NOT NULL DEFAULT '', updated_at INTEGER NOT NULL DEFAULT 0)`
    (idempotent create in an `ensure_stt_settings(db)` called from `startup.rs` and the routes).
* The worker (`live_segments.rs`), `/api/stt/transcribe` and the audio-job transcription (`recap_jobs.rs:1473-1481` → `stt::transcribe`, which needs the same options parameter) build `SttOptions`
  from the world settings and the caps. `language` is sent only when set and accepted; `verbose` only when supported. Keep the verbose segments of a live segment
  in `meta.words = [[start, end, text], …]` (for MIC-22 click-to-seek).
* `assets/templates/settings.html`, inside `#mic-settings`, a GM-only block "Speech-to-text for this world": language select (Auto + the 23 languages of `nd-i18n.js`'s picker,
  as ISO codes), a "Probe Studio" button with the result, and a vocabulary checkbox plus extra terms (MIC-17 fills them in).

**Tests:** `rust/nd-gateway/tests/mic_stt.rs` (extend; the mock answers 400 to any request carrying a `prompt` field, and gives `segments` only for verbose_json):
* `the_probe_records_what_studio_accepts`: `accepted.prompt == false`, `accepted.language == true`, `verbose == true`.
* `language_is_sent_only_when_set_and_accepted`: set the world language "ru" → the mock saw `language=ru` on `/api/stt/transcribe`; with `accepted.language == false` (store it directly) → not sent.
* `settings_are_gm_only_and_per_world` (a player → 403).
* lib test in `stt.rs`: `#[test] fn multipart_has_optional_fields_only_when_set()` (factor the body builder into a pure `fn multipart_body(boundary, model, filename, audio, opts) -> Vec<u8>` and test it).

**Verify:** `cd rust && cargo test -p nd-gateway --test mic_stt`; `cd rust && cargo test -p nd-gateway --lib stt::`.

**Risks/Rollback:** a Studio that 400s on an unknown field. That is why every field is gated by the probe. With no probe, nothing new is sent. Revert to roll back.

**Depends on:** MIC-02, MIC-12.

### MIC-17 Campaign vocabulary: a prompt when Studio takes one, name suggestions when it does not (M)
Status: DONE 47abed98

**Problem/evidence:** fantasy names are what STT gets wrong, and the app knows them all (entities, Campaign Room pins, party members).

**Change:**
* `mic.rs`: `pub(crate) fn vocabulary(db, world_id, session_id) -> Vec<String>`, at most 120 names, in priority order:
  1. the session's campaign pins (`campaigns.session_id = sid`, else the world's first campaign; `session_room_items` of that campaign; resolve entity names with the same
     lookups `session_room` uses);
  2. the party members of the world's parties (find the parties table and the members column with `grep -n "CREATE TABLE IF NOT EXISTS parties" rust/nd-gateway/src`);
  3. the session's `npcs_json` names;
  4. the world settings' `extra_terms` (comma or newline separated).
  De-duplicate case-insensitively; skip names shorter than 3 characters.
* `prompt_for(names)` → `"Names: " + names.join(", ")`, cut to about 600 characters (Whisper prompts are limited to about 224 tokens; **assumed** to apply to Studio's model).
  It is sent as `prompt` only when the world setting `vocabulary` is on **and** `accepted.prompt`.
* `pub(crate) fn suggest_names(text, names) -> Vec<(String /*heard*/, String /*name*/)>`: a deterministic fuzzy match. Compare tokens and bigrams of the transcript
  against each name: normalised Levenshtein ≤ 0.34 of the name length, the same first letter, length ≥ 4; skip exact matches and common words (a small stoplist).
  It never edits the text. Its output is stored in `meta.name_suggestions` per segment and shown in MIC-22.
* `GET /api/stt/vocabulary?session_id=` (GM) → `{names: [...], prompt: "...", will_send_prompt: bool}`, shown in the settings block. The MIC-11 test sentence uses the first 4 names.

**Tests:** `rust/nd-gateway/tests/mic_stt.rs`:
* `vocabulary_comes_from_pins_parties_and_extra_terms`: seed an NPC entity "Varga Orlov" pinned in the campaign, a party member "Kessa Morn" and extra term "Silver Wardens" → all three, pins first.
* `the_prompt_is_sent_only_when_on_and_accepted`.
* lib test `#[test] fn suggest_names_finds_close_misspellings()`: "warga orlof drew his blade" + ["Varga Orlov"] → one suggestion; "the cat sat" → none.

**Verify:** `cd rust && cargo test -p nd-gateway --test mic_stt`; `cd rust && cargo test -p nd-gateway --lib mic::`.

**Risks/Rollback:** a prompt can bias Whisper into repeating names on silence. MIC-15 skips silence, and the setting is off by default. Revert to roll back.

**Depends on:** MIC-16.

### MIC-18 A structured transcript: segment timestamps, paragraphs, gap markers and quality flags (M)
Status: DONE 57f42796

**Problem/evidence:** B11.

**Change (`live_segments.rs`):**
* Add `pub(crate) fn render_transcript(db, sid) -> String`:
  * If `game_sessions.live_transcript_legacy` (a new nullable TEXT column, added idempotently) is non-empty, start with it and a blank line.
  * Then each recording in order of its first `started_at_ms`, each segment in index order:
    * when `stats.gap_before_ms ≥ 5000`, a line `[— <clock> not recorded (<kind>) —]`;
    * then `[<h:mm:ss offset from the recording's first segment>] <text>` as its own paragraph (skip empty and silent segments; use `meta.text_edited` when MIC-22 set it);
    * bookmarks and notes (MIC-20) interleaved by time as `[★ <h:mm:ss>] <text>`.
  * Plain text, no HTML. Recap jobs keep reading `live_transcript` unchanged.
* The first time a session gets a structured segment and `live_transcript_legacy` is NULL, copy the current `live_transcript` into it. From then on `live_transcript` is
  **always** `render_transcript` (written after every commit, instead of MIC-12's append).
* Quality flags in `meta.flags` per segment, set by the worker: `narrowband` (stats.quality), `clipped` (clipped_ratio > 0.001), `quiet` (peak_db < -35),
  `mostly_silence` (speech_ratio < 0.1), `repeats_collapsed` (the text changed under `collapse_repeats`), `hallucination_*` (MIC-15).
  `/live/status` returns `flags` and `stats` per segment.
* The client (`session-detail.js` `liveSetTranscriptDisplay`): when the status has segments, render them as a list (the timestamp, then the text, then small flag icons with
  `title` explanations, and the gap lines), keeping the plain text for the download link. Escape everything (use `textContent`).
* "⬇ Download .md" serves the rendered text (no change: it reads `live_transcript`).

**Tests:** `rust/nd-gateway/tests/live_segments.rs`:
* `the_transcript_has_timestamps_and_gap_markers`: two segments with `started_at_ms` 0 and 65000, the second with `gap_before_ms: 15000, gap_kinds: ["mic-lost"]` → the transcript contains
  `[0:00:00] seg 0` and `[— 0:15 not recorded (mic-lost) —]` and `[0:01:05] seg 1`.
* `legacy_text_is_kept_before_structured_segments`: set `live_transcript = "old words"`, then upload → the transcript starts with "old words".
* `flags_are_reported`: stats with `quality: "narrowband"` → flags contain "narrowband".
* lib test `#[test] fn clock_formats_offsets()`.

**Verify:** `cd rust && cargo test -p nd-gateway --test live_segments`; `cd rust && cargo test -p nd-gateway --lib live_segments::`.

**Risks/Rollback:** recaps now see `[0:12:00]` markers. Small models handle them; the recap prompt is unchanged. If a recap test breaks on the format, strip the
markers in `text_recap_plan` with a regex (one line) instead of changing the stored text. The legacy column keeps the old text, so revert loses nothing.

**Depends on:** MIC-12 (and MIC-08 for gap stats; works without them).

### MIC-19 Storage: size accounting, delete audio but keep the transcript, the free-space view, re-transcribe with another model (M)
Status: DONE 816c076b

**Problem/evidence:** section 1.3 (no delete, no totals, backups grow). Keeping the raw audio is only worth it if it can be re-transcribed with a better model.

**Change:**
* `mic.rs` `GET /api/stt/storage` (GM): walk `uploads/live/<sid>` for the sessions of the active world →
  `{sessions: [{id, title, bytes, segments, oldest, newest}], total_bytes, free_bytes, reserve_bytes}`.
* `live_segments.rs` `POST /api/sessions/{sid}/live-audio/delete` (session editor):
  * refuse with 409 while any segment is `stored`/`transcribing` ("Still transcribing: try again when it is done");
  * otherwise delete the files of the session's `uploads/live/<sid>` tree, set `live_audio_files_json = '[]'` and `live_segments.audio_rel = ''`, keep every text;
  * answer `{"deleted_bytes": n}`.
* `POST /api/sessions/{sid}/live/retranscribe` `{model?: string from the Settings STT list, recording_id?: string}` (session editor): every `done`/`failed`/`silent` segment that still has audio →
  `status = 'stored'`, `model = <model or ''>`, `meta.prev_text = text`. `kick`. Answer `{"queued": n, "audio_seconds": sum}`.
* UI:
  * the Settings `#mic-settings` gets a GM block "Recordings on the server": the table, total versus free disk, and per session "Delete audio".
  * `sessions/detail.html`, next to the raw-audio line (`#live-audio-status`): "🗑 Delete audio (keep transcript)" and "🔁 Re-transcribe…" (a prompt with the model list from
    `/api/ai/unsloth/audio-models`, the existing route, and the estimate "about <audio_seconds / speed>").
* Confirm dialogs: say that deleting cannot be undone, and that re-transcribing replaces the text (the old text is kept in `meta.prev_text` per segment).

**Tests:** `rust/nd-gateway/tests/live_segments.rs`:
* `deleting_audio_keeps_the_transcript`: after done → delete → files gone, the transcript unchanged, `/live-audio` count 0.
* `delete_is_refused_while_transcribing` (a `stored` row) → 409.
* `retranscribe_uses_the_chosen_model`: the mock records `model` → "large-v3" on the second pass, and `meta.prev_text` is set.
* `storage_totals_are_per_world_and_gm_only`.

**Verify:** `cd rust && cargo test -p nd-gateway --test live_segments`.

**Risks/Rollback:** deleting is destructive by design and asks first. Revert to roll back.

**Depends on:** MIC-12, MIC-16 (model selection plumbing).

---

### Phase 3: table-top features and the post-session job

### MIC-20 Bookmarks ("mark this moment") and quick timestamped notes while recording (M)
Status: DONE 47952cae

**Problem/evidence:** the GM cannot flag "this was important" or jot a note at the right moment during play.

**Change:**
* Schema (in `ensure_live_segments`):
  ```sql
  CREATE TABLE IF NOT EXISTS live_marks (
    id INTEGER PRIMARY KEY AUTOINCREMENT, world_id INTEGER NOT NULL, game_session_id INTEGER NOT NULL,
    recording_id TEXT NOT NULL DEFAULT '', at_ms INTEGER NOT NULL, kind TEXT NOT NULL DEFAULT 'bookmark', text TEXT NOT NULL DEFAULT '',
    user_id INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL DEFAULT 0);
  ```
* Routes (session editor): `POST /api/sessions/{sid}/live/marks` `{recording_id, at_ms (client epoch ms), kind: "bookmark"|"note", text ≤ 500}` → `{id}`;
  `POST /api/sessions/{sid}/live/marks/{id}/delete`. `/live/status` includes `marks`. `render_transcript` interleaves them (MIC-18).
* UI (`sessions/detail.html` and `session-detail.js`):
  * while recording, a "★ Mark" button and a one-line "Note…" input with Enter to save;
  * keys: **M** = mark and **N** = focus the note box, only when focus is not in an input, textarea or contenteditable; also **Alt+M** = mark (Alt+M is free:
    `grep -rn altKey static/js` shows only Alt+P and Alt+K);
  * a checkbox "Also add notes to tonight's play log" (remembered per browser) that also POSTs `{text}` to the existing `/api/campaign-room/<cid>/log`
    (`session_room.rs` header; cid 0 = the world's first campaign).
  * A mark made while offline is queued in memory and sent with the next successful upload (never lost silently; shows "1 mark waiting").

**Tests:**
* `rust/nd-gateway/tests/live_segments.rs`: `marks_appear_in_the_transcript_at_their_time` (a segment at 0 lasting 60 s, a note at 30 s → `[★ 0:00:30] ambush planned` between paragraphs);
  `marks_are_editor_only`.
* Node `rust/nd-gateway/tests/mic_core.js`: `test('mark keys are ignored while typing')` for a pure `ndMicCore.isMarkKey(event, activeTag)`.
* Browser `mic_live.test.js`: `test('pressing M while recording adds a bookmark')` → the DB has one `live_marks` row.

**Verify:** `cd rust && cargo test -p nd-gateway --test live_segments`; `node --test rust/nd-gateway/tests/mic_core.js`; the browser command.

**Risks/Rollback:** a key conflict with a page that uses M or N. Check with `grep -rn "'m'\|\"m\"\|'n'" static/js/session-detail*.js` first. Revert to roll back.

**Depends on:** MIC-18.

### MIC-21 Dictation for the AI Chat and Workbench composers: push-to-talk and hands-free, Esc or a cancel word (M-L)
Status: DONE aec199d0

**Problem/evidence:** the AI Chat mic attaches an audio file (`nd-base-fetch-guard.js:220-246`). The Workbench has no mic (`workbench-chat.js:340-349`). Talking to the AI at the table should put
words in the box.

**Change:**
* New `static/js/nd-dictation.js` (browser glue, uses `ndMicCore`): `ndDictation.attach(textarea, button, {onError})` → `{stop()}`.
  * **Click** toggles hands-free: open the mic (`ndMicOpen`), run the VAD (MIC-14), and after speech followed by ≥ 1.2 s of pause, cut the clip and POST it to
    `/api/stt/transcribe` (MIC-02). Insert the text at the cursor with `ndDictate.join` (reuse `nd-dictate.js`'s pure `join`) and keep listening.
    It stops after 30 s of silence or on a second click.
  * **Press and hold** the button (≥ 300 ms) is push-to-talk: record while held, transcribe on release, stop.
  * **Alt+M** in the focused composer toggles hands-free. **Esc** while listening discards the clip in progress and stops. Esc must not also cancel a running AI turn:
    stop propagation when dictation handled it.
  * Cancel by voice: when the trimmed transcript, lower-cased and stripped of punctuation, is one of `ndMicCore.CANCEL_WORDS` ("cancel", "отмена", "abbrechen", "annuler",
    "cancelar", "キャンセル", "取消"), the clip is dropped and nothing is inserted.
  * **Never auto-send** (OD-5). The text goes into the box; Enter sends as today.
  * The state shows on the button (🎤 idle / 🔴 listening / ⏳ transcribing) with `aria-pressed` and an `aria-live="polite"` status span.
* Wire it:
  * `ai_chat/_tab_chat.html:177-179`: the 🎤 button becomes dictation. Keep "record as an attachment" as an item in the ⚙ menu (MIC-05) for a voice memo.
  * `assets/templates/workbench.html`: add a 🎤 button next to `#wb-chat-attach`. In `workbench-chat.js` `init()`, call `ndDictation.attach($("wb-chat-input"), $("wb-chat-mic"))`.
  * Entity Ask-AI (`entities/detail.html:524`): the same.
* Load `nd-dictation.js` on those pages (after `nd-dictate.js`, which must also be loaded there; it is pure and small).

**Tests:**
* Node `rust/nd-gateway/tests/mic_core.js`: `test('cancel words are recognised in several languages and ordinary text is not')` ("Cancel." → true, "отмена" → true,
  "cancel the order" → false).
* Node `rust/nd-gateway/tests/dictate.js` (new, for the existing untested `nd-dictate.js` `join`): `test('join adds one space and capitalises after a full stop')`.
* Browser `rust/nd-gateway/tests/browser/mic_dictation.test.js`:
  * `test('hands-free dictation fills the AI chat box after a pause')`: WAV `[{speech: 2}, {silence: 3}]`, mock answers "roll for initiative" → `#ai-input` contains "roll for initiative",
    and no message was sent (no chat request seen).
  * `test('Esc cancels without inserting')`.
  * `test('the workbench composer has a working mic')`: open a Workbench project page (create one through its API first, as the Workbench tests do: `grep -rn "projects" rust/nd-gateway/tests/world_workbench*.rs`),
    dictate → `#wb-chat-input` filled.

**Verify:** `node --test rust/nd-gateway/tests/mic_core.js rust/nd-gateway/tests/dictate.js`; the browser command with `mic_dictation.test.js`.

**Risks/Rollback:** a hot mic in the AI Chat. The button state is always visible, and listening stops after 30 s of silence. Revert to roll back (the old attach behaviour is
still in `ndToggleAttachMic`).

**Depends on:** MIC-02, MIC-04, MIC-14.

### MIC-22 Segment review: playback with click-to-seek, manual speaker and kind tags, text fixes, name suggestions (M)
Status: DONE ee56573e

**Problem/evidence:** after the session the GM cannot hear a passage again, or say who spoke or whether it was in character.

**Change:**
* `live_segments.rs`:
  * `GET /api/sessions/{sid}/live/segments/{rid}/{idx}/audio` (session editor): `files::send` the segment file (Range supported). 404 when `audio_rel` is ''.
  * `POST /api/sessions/{sid}/live/segments/{rid}/{idx}/meta` `{speaker?: string ≤ 60, kind?: "ic"|"table"|"rules"|"", text?: string ≤ 20000}`. It sets `meta.speaker`, `meta.kind` with
    `meta.kind_source = "gm"`, and `meta.text_edited` (the original stays in `text`). Re-render the transcript. In `render_transcript`, a speaker shows as `[0:12:00] **Varga:** …`.
* A review view: a "📝 Review transcript" toggle on the session page (or a section under the live panel) listing segments:
  * timestamp ▶ (plays that segment's audio in one shared `<audio>` element). When `meta.words` exist (MIC-16), each word span is clickable: it seeks to `start` within the
    segment and highlights while playing (`timeupdate`).
  * a speaker select (the party members from MIC-17's vocabulary list, "GM", "Table", or "Other…" free text) and a kind select (In character / Table talk / Rules / —);
  * an ✎ edit-text button;
  * name suggestions as chips "warga orlof → Varga Orlov?". A click applies the replacement into `text_edited` for that segment only.
* Players never see this (session editor routes only; the page section renders only for editors: reuse whatever guards `#live-record-btn`).

**Tests:** `rust/nd-gateway/tests/live_segments.rs`: `segment_audio_is_served_with_range_to_editors_only` (206 for the GM, 404 for a player); `meta_sets_speaker_and_kind_and_rerenders`
(the transcript contains `**Varga:**`); `edited_text_is_used_and_the_original_kept`.
Browser `rust/nd-gateway/tests/browser/mic_review.test.js`: `test('clicking a timestamp plays that segment')` → after the click, `audio.currentSrc` ends with `/live/segments/<rid>/0/audio` and
`audio.paused === false` (autoplay is allowed by the launch flag).

**Verify:** `cd rust && cargo test -p nd-gateway --test live_segments`; the browser command.

**Risks/Rollback:** a long session is hundreds of segments. Render 50 at a time with the existing `nd-load-more.js` pattern. Revert to roll back.

**Depends on:** MIC-18, MIC-10, MIC-17 (suggestions; optional).

### MIC-23 The post-session pipeline: a server job that cleans the transcript and hands it to the recap, chunked, resumable, cancellable, GM-only (L)
Status: DONE 147dc84f

**Problem/evidence:** today the GM presses "Summarize transcript" on the raw text. The goal is: transcript → cleaned transcript → session summary (and optionally a
Campaign Room note), as one job that survives the page closing (the `campaign_summary.rs` pattern).

**Change:** new module `rust/nd-gateway/src/live_pipeline.rs` (`handles` / `serve`, wired in `lib.rs`; header doc comment in the style of `campaign_summary.rs:1-17`).
* Tables (idempotent `ensure_live_pipeline`):
  * `live_pipeline_runs(id, world_id, game_session_id, status TEXT /* running|done|error|cancelled|interrupted */, phase TEXT, total_chunks, done_chunks, options_json, result_json, error, created_at, updated_at, created_by)`;
  * `live_pipeline_partials(run_id, stage, idx, key, text, PRIMARY KEY(run_id, stage, idx))`.
* Routes (GM, session in the active world): `GET|POST /api/sessions/{sid}/live/pipeline`, `POST /api/sessions/{sid}/live/pipeline/cancel`. A POST while one is running → 409
  (check and insert in **one** `BEGIN IMMEDIATE` transaction; CR-04's lesson in `CAMPAIGN_ROOM_PLAN.md` B5). Options: `{clean: true, classify: false (MIC-24), recap: true, room_note: false, model: ""}`.
* Phases, each saving progress in the run row (and partials) so a restart or Continue reuses work:
  1. **wait:** if any segment is `stored`/`transcribing`, poll every 10 s (cancellable) until none is.
  2. **clean (deterministic, no LLM):** start from `render_transcript` (MIC-18). Drop `hallucination_removed` text (already empty), apply GM text edits, collapse repeats,
     drop exact duplicate consecutive paragraphs (seam duplicates), and collect `name_suggestions` into a "Names to check" list (never auto-applied). Save as
     `result_json.cleaned` (a string), **never** overwriting `live_transcript`.
  3. **recap:** insert an `audio_jobs` row exactly like `text_recap_plan` (`recap_jobs.rs:1206-1213`), with `transcript = cleaned` (or the MIC-24 filtered text), so the existing
     durable recap job (checkpoints, RAG, retry ladder) does the summary. Store its `job_id` in `result_json`. Then poll it until it finishes; cancel cancels it too
     (find the audio-job cancel path: `grep -n "cancel" rust/nd-gateway/src/ai/recap_jobs.rs`).
  4. **room note (optional):** add a GM-only `note` pin "Session <n>: transcript notes" in the session's campaign, with the names to check, the bookmarks (MIC-20) and a link to
     the session. Reuse the insert shape of `campaign_summary.rs` `save_result` (pin into a section "Sessions" once; update on re-run).
* Registry of abort handles and a `sweep` at start-up (running → interrupted), copied from `campaign_summary.rs:254-269`.
* UI: a "✨ After the session" box under the live panel (`static/js/live-pipeline.js`, with a pure `describe(run)` exported for Node like `campaign-summary.js`). It has the option checkboxes, a
  Start button, progress "phase · X of N", Cancel and Continue, a link to the recap job, "Names to check", and the "Download cleaned transcript" link
  (`GET /api/sessions/{sid}/live/pipeline/cleaned.md`, GM). When the run finishes with the page open (visible or hidden tab), show a desktop Notification if permission was
  already granted (`liveRaiseAlert`'s pattern), and update the tab title.

**Tests:** `rust/nd-gateway/tests/live_pipeline.rs` (new; a mock Studio for chat completions: copy `tests/campaign_summary.rs`'s mock, which recognises its prompts by phrase):
* `the_pipeline_cleans_then_starts_a_recap_job`: segments with a duplicated paragraph and a hallucination → `result.cleaned` has the paragraph once; an `audio_jobs` row with
  `purpose='session_recap'` and that transcript exists; the run ends `done` once the job is done.
* `it_waits_for_transcription`: one `stored` segment and the worker paused (no backend) → phase `wait`; add the backend and kick → it proceeds.
* `a_second_start_is_refused_with_409`, `cancel_stops_and_marks_cancelled`, `sweep_marks_running_interrupted`, `players_are_refused`.
* `the_room_note_is_pinned_once_and_updated_on_rerun`.
* Node `rust/nd-gateway/tests/live_pipeline.js`: `test('describe shows phase, progress and the names to check')`.

**Verify:** `cd rust && cargo test -p nd-gateway --test live_pipeline`; `node --test rust/nd-gateway/tests/live_pipeline.js`.

**Risks/Rollback:** two jobs (the pipeline and the recap) to keep consistent. The pipeline only *starts* and *watches* the recap job, so a recap failure shows as the pipeline's error with the job link.
Tables are additive; revert to roll back.

**Depends on:** MIC-18 (MIC-20 and MIC-22 optional).

### MIC-24 In-character / table talk / rules: an AI labelling step, overridable, and a recap option to leave table talk out (M)
Status: DONE b827872e

**Problem/evidence:** recaps of raw table audio mix the story with pizza orders and rules lookups.

**Change:**
* `live_pipeline.rs` phase **classify** (when `options.classify`): chunk the cleaned segments (by tokens, as `campaign_summary` budgets with `long_io::known_window`) and ask the model
  for one label per segment id, as strict JSON lines `{"i": <segment id>, "k": "ic"|"table"|"rules"}`. Use the lowest effort and no thinking, like `campaign_summary`'s `ask`.
  Save each chunk's answer as a partial (resumable). An unparsable line leaves that segment unlabelled. Labels go into `meta.kind` with `meta.kind_source = "ai"` **only when the GM
  has not set one** (`kind_source = "gm"` always wins).
* Option `recap_skip_table_talk` (default **off**): the recap phase sends only segments whose kind is not `table` (unlabelled ones are kept).
* The review view (MIC-22) shows AI labels as "🤖 table talk (guess)", and one click confirms or changes it (becoming `gm`).

**Tests:** `rust/nd-gateway/tests/live_pipeline.rs`: `classify_labels_segments_but_never_overrides_the_gm` (the mock labels everything `table`; a GM-tagged `ic` segment stays `ic`);
`skip_table_talk_leaves_it_out_of_the_recap_input`; `a_garbled_answer_leaves_segments_unlabelled`.

**Verify:** `cd rust && cargo test -p nd-gateway --test live_pipeline`.

**Risks/Rollback:** wrong labels drop story from a recap only when the GM opts in. Revert to roll back.

**Depends on:** MIC-23, MIC-22.

---

### Phase 4: polish

### MIC-25 Per-user defaults on the account; per-browser device choices stay local (S)
Status: DONE 918ae481

**Problem/evidence:** device ids and labels are per machine, but the preferred preset and the dictation behaviour are per person (phone and PC).

**Change:**
* `mic.rs` `GET|POST /api/mic/prefs` (signed-in user): store `{preset, overrides, dictation: {holdMs, silenceStopSec}}` (validated with the same rules as `resolvePreset`, unknown
  keys dropped) in `user_view_prefs` with `section = 'mic'` and `prefs_json` written directly (not through `view_clean`, which only knows layout sections).
* `nd-mic-core.js` `effectivePrefs(local, account)`: the device always comes from the browser. The preset comes from the browser when it was chosen in this browser
  (`local.presetChosenHere`), else from the account. `nd-mic-panel.js` saves a preset change to both.

**Tests:** `rust/nd-gateway/tests/mic_stt.rs`: `mic_prefs_round_trip_and_are_per_user` (two users differ, junk is dropped). Node `mic_core.js`: `test('the device is local and the preset falls back to the account')`.

**Verify:** `cd rust && cargo test -p nd-gateway --test mic_stt`; `node --test rust/nd-gateway/tests/mic_core.js`.

**Risks/Rollback:** none known; revert.

**Depends on:** MIC-05.

### MIC-26 Accessibility, keyboard, phone layout and translations (S-M)
Status: DONE 5dda7745

**Change:**
* `aria-live="assertive"` on `#live-alert` (it has `role="alert"` already), `role="meter"` with `aria-valuemin/max/now` (dBFS) on the meter, `aria-pressed` on mic toggles, visible focus,
  and the shortcuts listed in each button's `title` ("Alt+M").
* Phone layout at 390 px: the live panel controls wrap, the panel popover becomes a bottom sheet (full width), tap targets ≥ 40 px. Check with
  `python3 scripts/phone_audit.py 390 844 gm` adapted to the session page if it runs, else by a Playwright screenshot at 390 px in the browser harness:
  `test('the session page has no horizontal overflow at 390 px')` in `rust/nd-gateway/tests/browser/mic_layout.test.js`
  (`document.documentElement.scrollWidth <= 391`).
* i18n: add rows for the new fixed UI words (the panel labels, preset names, quality short texts, "Mark", "Note…", "Test microphone") to the built-in dictionaries
  (`static/i18n/{ru,zh,ja,es,de,fr}.json`; `docs/I18N.md` §2). Long dynamic messages are left to the AI translation path, as everywhere else.

**Tests:** the layout test above; Rust `mic_pages.rs` `alerts_are_announced` (the page has `aria-live` on `#live-alert`).

**Verify:** `cd rust && cargo test -p nd-gateway --test mic_pages`; the browser command with `mic_layout.test.js`.

**Risks/Rollback:** none; revert.

**Depends on:** MIC-05, MIC-07, MIC-20, MIC-21 (only the parts that exist; skip missing ones).

### MIC-27 Docs and status (S), at the end of every pass
Status: DONE b6e169ee (pass 1), 02e1d7da (pass 2), 060e98fb (pass 3)

**Change:** create or extend `docs/MICROPHONE.md`. It is the user guide:
* choosing a mic and preset;
* Bluetooth and the M0 Plus (copy section 2 of this plan, trimmed);
* the mic test;
* what the warnings mean;
* storage and deletion;
* the Studio language and vocabulary settings and what is unverified;
* the post-session pipeline;
* privacy (who can hear the audio).
Also add a paragraph to `docs/FORK_STATUS.md` (done/next) naming the items done in this pass, the routes added to `docs/API_REFERENCE.md`, and a "Superseded by MIC-xx" note
in `docs/LIVE_RECORDING_AUDIT.md` for B6-B13 where fixed.

**Tests:** none (docs).

**Verify:** `git diff --stat` shows only docs.

**Depends on:** the items of the pass.

---

## 4. Execution rules for Sonnet

1. **Branch:** work only on `claude/github-repos-review-nett3f`. Start each pass with `git fetch origin claude/github-repos-review-nett3f && git merge --no-edit FETCH_HEAD`.
   Never commit to `main`, never force-push, never rewrite history.
2. **Order:** do the items of your pass in the order listed in section 6. Respect `Depends on`. If a dependency is not DONE, mark the item `SKIPPED (dependency MIC-xx not done)`.
   For a browser-only part whose harness (MIC-06) is SKIPPED, skip just that part and say so in the status.
3. **One item = one or more small code commits**, then **one separate "Plan status" commit** that edits only this file. It changes `Status: TODO` to
   `Status: DONE <short hash of the last code commit>` or `Status: SKIPPED <one-line reason>`. The message is `Plan status: MIC-xx DONE` (or SKIPPED).
4. **Commit by explicit paths** (`git add <file> <file>`), never `git add -A` or `.`. Every commit message ends with:
   ```
   Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
   Claude-Session: https://claude.ai/code/session_01XGhTZnvWS9xughLAj7qqUW
   ```
   If your own session's system message gives different trailers, use those.
5. **Disk and tests:** run `df -h /` before the first cargo command of a pass and before any `cargo build`. If less than **5 GB** is free, delete stale test executables first:
   `find rust/target/debug/deps -maxdepth 1 -type f -perm -u+x -mtime +1 -delete`. If it is still under 5 GB, run `cd rust && cargo clean -p nd-gateway` and expect a longer build.
   Run **only** the targeted commands named in the item (plus `node --test rust/nd-gateway/tests/*.js` after any JS change; it takes about a second). Never run the whole
   `cargo test`. Integration tests run in process and do **not** need the release binary. The browser tests need `cargo build -p nd-gateway --bin nd-gateway` (debug).
6. **Two attempts, then skip:** a test that cannot be made to pass after two honest attempts means revert that item's changes (`git checkout -- <files>` before committing,
   or `git revert <hash>` after), mark it `SKIPPED <failing test name>`, and move on.
7. **CLAUDE.md rules:** server behaviour in Rust only; no Python process, no hybrid fallback (in the Rust-only image never `return None` for a case you can handle);
   a Rust test for every new route and behaviour; a Node test for every new pure JS helper; templates in `assets/templates`, scripts in `static/js`; never touch
   the owner's live data (temp databases only).
8. **Access:** every new route that reads or writes recordings, transcripts or segments checks the **session editor** rule (section 3, common names). GM-only routes check `p.is_gm`.
   Every new route's test includes a player refusal.
9. **Schema:** only additive and idempotent changes (`CREATE TABLE IF NOT EXISTS`, `PRAGMA table_info` before `ALTER TABLE … ADD COLUMN`), applied at start-up **and** at the top of the
   module's routes.
10. **Never decide an OWNER DECISION** (section 5). Implement the safe default the item names, or skip.
11. **Privacy:** never log transcript text or audio bytes (log ids and sizes only). Never add audio or transcripts to an export or a player-visible page.
12. **Honesty:** in commit messages and docs, say what was not verified (real Bluetooth, iOS, Android, the real Studio's handling of `language`/`prompt`).
13. Push after each status commit: `git push origin claude/github-repos-review-nett3f`.

---

## 5. OWNER DECISIONS (do not implement; the executor skips these)

| Id | Question | Planner's recommendation |
|---|---|---|
| OD-1 | **Retention default for raw audio.** Today it is kept until the session or world is deleted. Auto-delete after N days? | Keep for now, and use MIC-19 (manual delete, sizes shown). If wanted: auto-delete raw audio **90 days** after the session, never while untranscribed, with a 7-day notice on the session page. |
| OD-2 | **Keep raw audio by default** ("Save raw audio" is ticked by default)? | Yes, keep it on: it enables re-transcription with a better model (MIC-19) and recovery. With MIC-12 the audio is on the server until transcribed anyway. |
| OD-3 | **Should players with session view access be able to read the live transcript** (`/sessions/{id}/transcript.md`, today allowed)? | No: make the raw live transcript editor-only. Players get the published player recap, which already exists. |
| OD-4 | **An LLM "who is speaking" guess** from party names and context? | Yes, as an opt-in button in the review view, labelled "guess", stored with `speaker_source: "ai"`, never shown to players and never stated as fact in recaps. |
| OD-5 | **Auto-send dictation on pause** in the AI Chat / Workbench? | Off by default. Offer a per-browser "send automatically after a pause" switch only after the owner has used dictation for a while. |
| OD-6 | **Push notifications with the browser closed** (Web Push) for "transcription finished / recap ready"? | Not for this feature alone (same as `CAMPAIGN_ROOM_PLAN.md` OD-5). MIC-23 notifies an open tab. |
| OD-7 | **Leave recordings out of `/admin/backup.zip`** (they can be many GB)? | Keep including them by default (a backup should be complete). Add an "exclude recordings" query flag later if backups get too big. |
| OD-8 | **Default chunk length** 60 s → 120 s once pause-aware cutting (MIC-14) exists? | 120 s target: fewer seams, and the pause cut removes the main reason for short chunks. |
| OD-9 | **Default preset** for new browsers: keep "Laptop or phone mic" (all processing on), or detect a speakerphone label and suggest the speakerphone preset? | Keep "laptop" as the default; when the label contains "EMEET", "Jabra", "Anker", "Poly" or "speakerphone", show a one-line suggestion, after the owner's A/B result confirms that preset is better. |
| OD-10 | **Use the browser's own speech recognition** (Chrome sends audio to Google) for live captions while recording? | No: Studio only, for privacy. Live text arrives per segment already. |
| OD-11 | **An LLM post-correction pass that rewrites names in the transcript** (beyond the deterministic suggestions of MIC-17)? | Only into the *cleaned* copy (MIC-23), never the raw transcript, and only after the owner has seen how good the suggestions are. |

---

## 6. The three Sonnet passes

Each pass is sized for one session. Run them in order. A pass starts by merging the branch (rule 1) and ends with MIC-27 for its items.

**Pass 1: reliability and visibility (11 items):** MIC-01, MIC-02, MIC-03, MIC-04, MIC-05, MIC-06, MIC-07, MIC-08, MIC-09, MIC-10, then MIC-27.

**Pass 2: capture and STT quality (10 items):** MIC-11, MIC-12, MIC-13, MIC-14, MIC-15, MIC-16, MIC-17, MIC-18, MIC-19, then MIC-27.

**Pass 3: table-top features and polish (8 items):** MIC-20, MIC-21, MIC-22, MIC-23, MIC-24, MIC-25, MIC-26, then MIC-27 (final docs and the FORK_STATUS paragraph).

If a pass runs out of time, stop after a status commit. The next pass starts with the first item still `TODO` in its own list, then the leftovers of the previous pass.

Sources for the device facts: [EMEET M0 datasheet (the original M0, not the Plus)](https://cdn.shopify.com/s/files/1/0594/9472/7851/files/Datesheet_M0.pdf),
[MakeTechEasier M0 Plus review](https://maketecheasier.com/review/emeet-officecore-m0-plus-speakerphone), [Newegg M0 Plus listing](https://www.newegg.com/black-emeet-m0-plus-wireless/p/19S-08EA-00001).
