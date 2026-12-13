# Microphone, recording and speech-to-text: the user guide

Written for the GM. The plan behind it is `docs/MICROPHONE_PLAN.md`; the older recorder audit is `docs/LIVE_RECORDING_AUDIT.md`. This guide covers what pass 1
shipped (MIC-01 to MIC-10). Parts that come with later passes are marked "planned".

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
* Not decided yet (owner decision OD-3): the live *transcript* (`/sessions/{id}/transcript.md`) is still readable by players with session view access.

## Planned (later passes)

Storage and deleting audio while keeping the transcript; the Studio language and vocabulary settings; the post-session pipeline; pause-aware cutting, silent
segments skipping the GPU, timestamps and gap markers in the transcript. They are described in `docs/MICROPHONE_PLAN.md`.

## Browser tests

`rust/nd-gateway/tests/browser/` holds Playwright tests that use Chromium's fake microphone with generated audio and the real gateway binary on a temporary
database (never real data). Run instructions are at the top of `harness.js`. They are not run by CI and skip when Playwright or the binary is missing.
