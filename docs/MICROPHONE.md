# Microphone, recording and speech-to-text: the user guide

Written for the GM. The plan behind it is `docs/MICROPHONE_PLAN.md`; the older recorder audit is `docs/LIVE_RECORDING_AUDIT.md`. This guide covers what passes 1 and 2
shipped (MIC-01 to MIC-19). Parts that come with the last pass are marked "planned".

Speech-to-text and the LLM run on Unsloth Studio. Everything here is per browser (the choices are kept in this browser's `localStorage`, key `ndMic:v1`).

## Choosing a microphone and a preset

Open **Settings > System > Microphone** (`/settings#mic-settings`), or click the small **gear** next to any mic button (AI chat, an entity's Ask AI, the audio
recap, the Speech tab, and the live recording). The panel has:

* **Microphone**: the list of inputs the browser knows, found again by *label* (device ids change between visits, labels do not). "Browser default" follows the
  system. Until the page has been allowed to use the microphone once, labels are empty: press "Allow microphone to list devices".
* **Preset**:
  * *Laptop or phone mic* (the default): echo cancellation, noise suppression and auto gain on, 32 kbps.
  * *Conference speakerphone / Bluetooth headset*: echo cancellation on, noise suppression and auto gain off (the device already does both), 32 kbps.
  * *Studio / USB mic*: no browser processing, 48 kbps.
  * *Custom*: three boxes and a bitrate.
  Every preset records **mono** and asks the browser for 48 kHz; the live recording stores Opus (WebM, or `.m4a` on Safari).
* **Test microphone**: opens the microphone the way the recorders do and shows what the browser **actually opened** (the device label, sample rate, channels,
  and which processing really applied). A red line says so when the browser opened something other than your chosen microphone.

## The meter and the warnings

The meter shows the level in dB with a peak-hold tick. It also reports, only when something changes:

* **CLIPPING: move the mic away or turn its gain down**: more than 0.1 % of the samples at full scale over 2 seconds.
* **Too quiet: speakers far from the mic?**: people are talking (above the noise floor) but never louder than -35 dBFS.
* **Quality**: measured from the *spectrum*, not from the sample rate the browser reports (browsers resample, so that number says nothing).
  *Phone-call quality (about 8 kHz)* means a Bluetooth hands-free profile: speech-to-text will miss more words, use USB if you can. *Wide-band call quality
  (about 16 kHz)* is fine for speech-to-text. *Full quality* needs nothing. A drop to phone-call quality in the middle of a recording raises an alert
  (a Bluetooth device probably switched profile).
* **No sound for 2.5 minutes**: a quiet-room watchdog (muted or wrong device).
* **Pure digital silence** (every sample exactly zero for 8 seconds): muted on the device, or the wrong input. This is a loud alert, because a quiet room
  never sends exact zeros.

On the live recording the opened device and preset are shown next to the meter ("🎙 Headset (EMEET M0 Plus) · Conference speakerphone"); hover it for the
sample rate, the processing and whether the screen is kept awake.

## What happens when the microphone drops

* The recorder asks for **the same device** again (found by label). It does **not** quietly continue on the laptop's own microphone.
* After **3 minutes** without it, the default microphone is opened once with a loud warning ("did not come back: recording from ... instead"). The page keeps
  checking (every 15 seconds and when devices change); when the chosen microphone is back it offers a **Switch back** button. Nothing switches by itself
  in the middle of a chunk.
* A microphone that disappears from the device list counts like a disconnect.
* Stretches that were not recorded are counted with a kind: *paused* (computer or tab suspended), *mic-lost*, *muted* (5 seconds or more) and
  *digital-silence*. They are listed in the "everything transcribed" message at the end.
* A hidden tab is not a pause by itself: the check also reads the audio clock (a throttled tab keeps recording; a sleeping computer stops it).
  Phones may stop the microphone of a tab in the background; the page says so once.

## Bluetooth and the EMEET OfficeCore M0 Plus

What is **known** and what is **assumed** (nothing here was checked on real hardware):

| Statement | Status |
|---|---|
| M0 Plus: four microphones, 360 degree pickup, noise cancelling and echo removal, USB-C or Bluetooth 5.0 | retailer listings |
| The original M0 (not the Plus) lists a 16 kHz microphone | datasheet of a different model |
| While a Bluetooth device's microphone is on, the link uses the call profile (8 kHz narrow-band or 16 kHz wide-band), and **the speaker output becomes call quality too** (music played through it thins out) | general Bluetooth behaviour; **assumed** for the M0 Plus |
| On Windows the speakerphone shows as two devices (Headset/Hands-Free with the microphone, Speakers stereo) and Chrome may pick the communications default | **assumed** |
| Browsers may silently use the built-in microphone when the Bluetooth one drops | common; the panel and the live recorder now detect it |
| iOS lets a page use only the system microphone (choose it in Control Centre) and suspends capture when the page goes to the background | **assumed** (WebKit behaviour as commonly reported) |
| A hardware mute usually delivers digital silence and the page cannot see the button | **assumed**; the digital-silence alert catches it |

Do the owner's hardware test script in `docs/MICROPHONE_PLAN.md` section 2.3 (pair, which microphone the browser uses, music thinning, the quality readout,
a drop test, A/B and USB versus Bluetooth, mute and sleep, phones) and write down what you see; the preset defaults are starting values and your result wins.

## Using the microphone buttons

The AI Chat, an entity's Ask AI and the Speech tab record a clip and attach it as audio. In this Rust-only image the upload stores the clip and the page then
asks `POST /api/stt/transcribe-upload` for the text (the chip shows "transcribing..."). For a recording longer than about a minute use the background job
button: the Cloudflare tunnel cuts a request at about 100 seconds. `POST /api/stt/transcribe` is the same without storing anything (used by later items).

## Who can hear the raw recording (privacy)

Raw table audio contains everything said at the table, including GM secrets. Since MIC-10:

* `GET /api/sessions/{id}/live-audio` and `/live-audio/download` need **edit access to the sessions section** (the GM, or an assistant who may edit sessions).
  Everyone else gets the same 404 as a missing session, so the route does not reveal that audio exists. Players are also stopped earlier by the global gate (403).
* The download answers `Range`, so the recording can be played and seeked in a browser.
* The pre-flight check (`/live-transcript/check`) now really probes Studio and shows "Transcription isn't ready" with Studio's message (for example a speech
  model that is not downloaded).
* The new routes of pass 2 (`/api/sessions/{id}/live/*`, `/live-audio/delete`, `/api/stt/capabilities*`, `/api/stt/settings`, `/api/stt/vocabulary`, `/api/stt/storage`) are GM / session-editor only: a signed-out caller gets 401, a player of the same world 403 (the global gate or the handler), anybody else 404.
* Not decided yet (owner decision OD-3): the live *transcript* (`/sessions/{id}/transcript.md`) is still readable by players with session view access.

## Testing the microphone before the session (MIC-11)

On the session page, **🧪 Test mic** (next to Start Recording) opens the Microphone panel and starts the test; the same test is in **Settings > Microphone**.

* **Test microphone** listens for 10 seconds with your chosen device and preset and then shows a checklist: which device opened (and a warning when it is not the chosen one),
  the noise floor, clipping, "too quiet", the measured quality class (phone-call / wide-band / full) and whether noise suppression and auto gain are off.
  Nothing is uploaded.
* **A/B presets (3 x 5 s)** records 5 seconds with each preset (laptop, speakerphone, studio), sends each clip to speech-to-text (`POST /api/stt/transcribe`, which stores
  nothing) and shows a table: what Studio heard, how long it took, the peak and noise levels. Read **the same sentence** each time; the page shows one built from your
  campaign's names when it knows some (MIC-17), else a fixed fantasy sentence. **Use this** on the winning row sets your preset. The first call can take a minute while Studio
  loads the speech model; the page says so after 10 seconds.

## How a live recording is stored and transcribed (MIC-12 to MIC-15)

* **Store first, transcribe later.** Each segment is uploaded to `POST /api/sessions/{id}/live/segments` and answered at once with "stored". The server transcribes the
  segments one at a time in the background (the same single-call lock as before), retries with a growing pause (5 s up to 60 s, 20 tries) while Studio is down, and
  appends the text in segment order. After you stop, the page says **"All recorded audio is safe on the server ... You can close this tab"** as soon as nothing is left in
  the browser. A gateway restart puts segments that were mid-transcription back in the queue. A segment whose earlier neighbour never arrived waits two minutes for it
  (`ND_LIVE_GAP_WAIT_SECS`), then goes on without it.
* **A full server disk** (below `ND_MIN_FREE_MB`, default 512 MB) answers 507 and the segment stays in your browser until there is room. The older append route honours the same guard.
* **A segment Studio cannot transcribe** (for example the speech model is not downloaded) is marked failed with Studio's message; fix the cause and press **Retry on the server**.
* **Cuts at pauses.** The chunk length is now a *target*: the recorder cuts at the first pause of at least half a second after it (at most 20 seconds later), using a cheap
  loudness-based voice detector, so words are not cut in half. A noisy room with no pauses gets the hard cut at +20 s.
* **Silent segments skip the GPU.** When the browser measured almost no speech and a peak below -45 dB, the server checks the file with ffmpeg and, if it agrees, marks the
  segment silent without calling Studio (a loud file is always transcribed, whatever the browser said). Known Whisper "silence phrases" (for example "Редактор субтитров",
  "Thanks for watching") on a mostly silent segment are removed from the transcript; the raw text stays in the segment's details. On a segment with real speech they are
  only flagged.

## Studio language and vocabulary (MIC-16, MIC-17)

**Settings > Microphone > Speech-to-text for this world** (GM only, per world):

* **Table language**: tells Studio which language is spoken, so short noisy chunks are not guessed wrong. Auto-detect by default.
* **🔬 Probe Studio**: five short test calls (the baseline, then one with each of `language`, `prompt`, `temperature` and `response_format=verbose_json`) that find out which
  fields Studio **accepts** (does not refuse). Until you probe, nothing new is sent to Studio. **What is not verified:** "accepted" is not "used". An OpenAI-style server may
  take a field and silently ignore it; the only way to learn whether Studio *uses* the language or the names is to compare real recordings (step 9 of the owner's test script
  in the plan). Nobody has run the probe against a real Studio yet.
* **Names as a hint**: when switched on and Studio accepts a `prompt`, the transcription request carries "Names: ..." built from the campaign's pins, the parties'
  members, the session's NPC picks and your extra terms (at most 120 names, about 600 characters; the length limit is assumed to match Whisper's). It is off by default
  because a prompt can bias the model into repeating names on silence.
* **Name suggestions** work with or without the hint: the server compares each transcribed segment with the names and stores pairs like "warga orlof" / "Varga Orlov" in the
  segment's details. It never edits the text.
* With a timed answer (`verbose_json` supported) the pieces' start and end times are kept per segment for later click-to-seek.

## The transcript format (MIC-18)

The live transcript is plain text built from the stored segments: each segment is its own paragraph `[h:mm:ss] text` (the offset from the recording's first segment), a line
`[— 0:15 not recorded (mic-lost) —]` marks 5 seconds or more of lost audio, and text the session had before this system (older recordings) stays in front. The download
and the recap read this text; recaps therefore now see the `[0:12:00]` markers. The page shows the same as a list with small flag icons: 📞 phone-call quality, 📢
clipped, 🔈 very quiet, 🤫 mostly silence, 🔁 repeats collapsed, 🚫 / ❓ a known silence phrase removed / suspected.

## Storage and deleting audio (MIC-19)

* **Settings > Microphone > Recordings on the server** (GM): the raw audio each session of this world holds, the total, the free disk space and the reserve below which new audio
  is refused, with **🗑 Delete audio** per session. `/admin/backup.zip` includes these recordings (owner decision OD-7 is open).
* On the session page, next to the raw-audio line: **🗑 Delete audio (keep transcript)** removes the files and keeps every text (it asks first; it cannot be undone; it is
  refused while segments are still waiting), and **🔁 Re-transcribe...** runs the speech model again over the stored audio with a model you name (the downloaded ones are
  listed). The old text of each segment is kept (and shown until the new text arrives). A segment saved with "Save raw audio" off has no audio and is not re-transcribed.

## Planned (the last pass)

Bookmarks and quick notes while recording, dictation in the AI Chat and Workbench, segment review (playback, speaker and kind tags, text fixes, name suggestions), the post-session
cleaning pipeline, account-level defaults, keyboard, phone layout and translations. They are described in `docs/MICROPHONE_PLAN.md`.

## Browser tests

`rust/nd-gateway/tests/browser/` holds Playwright tests that use Chromium's fake microphone with generated audio and the real gateway binary on a temporary
database (never real data). Run instructions are at the top of `harness.js`. They are not run by CI and skip when Playwright or the binary is missing.
