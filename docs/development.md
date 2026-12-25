# Lowspeak — Development

How Lowspeak is built, tested and laid out, and the rules its code follows.

## Overview
Native macOS menu bar app for speech-to-text, written in Rust. Hold fn (Globe) to record, release to transcribe and paste. Rust with `objc2` bindings to AppKit and the other system frameworks, built with Cargo — no Xcode.

## Tech Stack
- **Language:** Rust 2024 edition, macOS 14+ (Sonoma); the disk image is universal (arm64 and x86_64), every other build is for this Mac's processor
- **UI:** `NSStatusItem` + `NSMenu` through `objc2-app-kit`; no window, no egui
- **Audio capture:** `cpal` (CoreAudio) at the device rate, mixed to mono, resampled to 16 kHz with `rubato` when recording stops
- **Audio compression:** AAC/M4A through AudioToolbox `ExtAudioFile` (WAV fallback)
- **Local transcription:** Whisper via `whisper-rs` (whisper.cpp, Metal) + NVIDIA Parakeet TDT on FluidAudio's CoreML models via `objc2-core-ml` (Neural Engine)
- **Online transcription:** OpenAI + Groq via the shared `NSURLSession` (multipart/form-data, provider detected from the key prefix); `ureq` only for model downloads
- **Preprocessing:** 80 Hz high-pass (biquad) + RMS normalisation with tanh soft clip
- **Post-processing:** optional LLM clean-up (filler words, grammar, app-aware formatting)
- **Hotkey:** Quartz event tap (`objc2-core-graphics`) on its own thread with a CFRunLoop
- **Login item:** `SMAppService`
- **Build:** `cargo xtask` (bundle, sign, deploy, DMG) — see Build & Deploy

## Architecture

### Layout
| Path | Purpose |
|---|---|
| `src/main.rs` | `NSApplication` setup, single-instance check, Accessibility prompt, app delegate (terminate) |
| `src/app/` | `state.rs` what the app decides, without AppKit or threads (events in, `Effect`s out), built from `recording.rs` (the running recording), `delivery.rs` (dictations on their way to the paste) and `model_library.rs` (installed models, the running download or deletion); `mod.rs` carries the effects out on the main thread; `capture.rs` the recorder on its own thread; `policy.rs` further decisions without AppKit (selection fallback, notification streaks, time limits, dictation order); `gesture.rs` fn hold/double-tap; `menu.rs` status item, icons, menu; `dialogs.rs` API key and vocabulary alerts; `notify.rs` user notifications; `reference.rs` Help → Quick Reference window; `feedback.rs` GitHub links of the Help menu; `about.rs` About panel; `updates.rs` Sparkle, loaded at run time where the bundle carries it; `platform.rs` everything `App` does outside its state, behind `Platform` and `Background`, and `Mac`, which does it |
| `src/hotkey.rs` | fn key detection via event tap |
| `src/dictation.rs` | dictation for another app that uses this crate (Vibeedit): Lowspeak's recorder, pipeline, models and settings (suite `com.lowspeak.app`, read only) with the host's own key store and log directory, results per text field in recording order; `Lowspeak.app` does not use it |
| `src/models.rs` | the settings enums and the model catalogue (`LocalModel::spec`); how a model runs and where it comes from is in `transcription/catalog.rs` |
| `src/audio/` | `mod.rs` sample rate and minimum length; `recorder.rs` capture, `vad.rs` silence trimming, `preprocess.rs` resampling, HPF and normalisation, `aac.rs` M4A encoding, `mp4.rs` M4A padding removal, `wav.rs` |
| `src/transcription/` | `service.rs` pipeline (`Services`), `mod.rs` `Api` (HTTP client, key store, cancellation, retry delay), `online.rs`, `postprocess.rs`, `hallucination.rs` (text Whisper writes without speech), `local.rs` model thread (`LocalEngine`, `ModelLoader`), `whisper.rs`, `parakeet/` (CoreML port of FluidAudio), `catalog.rs` engine and pinned repository commit of each model, `model_store.rs` paths/download/delete (`ModelStore`, `Library`), `hf.rs` checked Hugging Face downloads (`Hub`), `error.rs`, `test_server.rs` local HTTP server for the download tests |
| `src/config/` | `settings.rs` (NSUserDefaults), `vocabulary.rs` (terms to spell exactly), `api_keys.rs` (keychain), `login_item.rs` |
| `src/i18n/` | `mod.rs` the `Texts` table and language choice; one file per language with menu, dialog, notification and error texts |
| `src/paste.rs` | clipboard backup, the dictation handed out on request, simulated ⌘V, restore after the read |
| `src/util/` | `filelog.rs` (`flog!` macro), `crash.rs`, `retry.rs`, `url_session.rs` (API requests, `HttpClient`), `http.rs` (`ureq` for downloads, key redaction), `numeric.rs` (saturating conversions), `main_thread.rs`, `paths.rs`, `version.rs` (the app version, compiled in from Cargo.toml) |
| `xtask/` | build tooling (`cargo xtask …`): `bundle.rs` Info.plist, bundle, install, universal program; `signing.rs`; `release.rs` DMG and notarisation; `version.rs` the version and raising it; `updates.rs` Sparkle download, update key, feed; `assets.rs` icon; `licenses.rs` `Acknowledgements.txt` |
| `tests/` | integration tests (see Tests); `fixtures/builtin.wav` a short recording from the built-in microphone |
| `docs/` | this guide |
| `assets/readme/` | the README in the other 34 interface languages |
| `.github/` | issue, discussion and pull request templates, CI |
| root | `Cargo.toml` (also the app version), `Makefile` (entry points), `rust-toolchain.toml`, `LICENSE-MIT`, `LICENSE-APACHE`, `CONTRIBUTING.md`, `SECURITY.md`, `CODE_OF_CONDUCT.md`, `ACCESSIBILITY.md` |
| `resources/` | `<language>.lproj/InfoPlist.strings` for the 35 interface languages: the microphone prompt's text |
| `release-notes/` | `<language>.md`: `RELEASE_NOTES.md` in the 34 other interface languages, for the update dialog |
| `assets/` | `icon.svg` (source of the app icon, splat's colours) and its render `icon-1024.png`, `AppIcon.icns`, `Lowspeak.entitlements`, `dmg-background.svg` (source of the disk image background) and its render `dmg-background.tiff` at 1× and 2× |
| `examples/transcribe.rs` | transcribe a WAV with a local model from the command line |

### Threads and state
- `State` decides everything the app does: keys, timers, finished work and menu choices go in, a list of `Effect`s comes out. It knows neither AppKit nor threads, so `app/state.rs` tests the paste order, the recording lifecycle and the model library without them. `App` carries the effects out and feeds the results back as events
- `App` reaches the Mac only through `Platform` (main thread: recorder, clipboard, notifications, dialogs, settings, keychain, login item) and `Background` (worker threads: transcription, downloads, deletion, the microphone list). `platform::Mac` is a thin layer of one call each; `tests/app.rs` puts substitutes in its place
- `App` lives in a `thread_local` on the main thread. `with_app(|app| …)` borrows it; `dispatch(|app| …)` queues work from other threads onto the main queue. Timers and callbacks go through `dispatch` too, so work that finds the state borrowed is re-queued, never dropped
- Never hold the `App` borrow across anything that spins the run loop (modal `NSAlert`, `NSApp.terminate`). `MenuTarget::menu_action` runs those outside the borrow
- Every menu choice is an `Action` that carries its data and goes through one exhaustive match; the menu is rebuilt in `menuNeedsUpdate:` from a `Snapshot`
- Opening a microphone takes up to two seconds with Bluetooth headsets, so the recorder runs on its own thread (`app/capture.rs`). The microphone list and the login item state are cached and refreshed on a background thread at launch and when the menu opens; a change rebuilds the open menu
- Download and delete threads catch panics and report them as failures, so the running operation always ends. A model being deleted can neither be chosen, loaded, downloaded nor used as fallback
- `dictation::Dictation` (for host apps) is called from any thread. `Phase` says how far the recording is; a stop or cancel while the microphone opens waits in `OnceOpen`. A recording stays `Closing` until the recorder has its stop, so the next start cannot overtake it. Events go through one outbox that one thread at a time empties outside the lock, which keeps their order and lets the host call back from an event
- `LocalTranscriber` owns the loaded model on one thread and handles preload/transcribe/unload in order. CoreML objects are not `Send`, which is why they stay on that thread. A panic in a command drops the loaded model and becomes an error; the thread keeps serving. `ModelLoader` is the seam its tests use
- Each transcription runs on its own thread (`service::run`), then dispatches the result back for pasting. A panic there becomes an `Engine` error, so the queue below never stalls.
- fn starts the next dictation while earlier ones are still transcribing. `policy::Dictations` hands the results over in recording order; pasting waits until no recording runs (no ⌘V while fn or Shift is held) and until the previous paste has restored the clipboard.
- `App` notes the process in front when a recording stops (`Destination`) and hands it to the paste, which leaves the text on the clipboard when another app is in front by then (`Pasted::AppChanged`)
- A failed dictation hands its 16 kHz recording back (`state::Recorded`, shared with the pipeline through an `Arc`, no copy); `State` keeps the latest one in memory, the menu offers Retry Failed Dictation, and the retry runs as a new dictation with the settings chosen then (`Transcription::audio`)
- `service::run` reaches everything outside itself through `Services`: `LocalEngine` (the model thread), `ModelStore` (installed models), and `Api` with an `HttpClient` (the shared URLSession) and a `KeyStore` (the keychain). The app passes `Disk` and `Api::SYSTEM`; `tests/pipeline.rs` passes substitutes.

### Data flow
```
fn DOWN → event tap thread → dispatch → App::fn_down → FnGesture → App::start_recording
  → Recorder::start (cpal, chosen or default mic), status Starting, HEAD request opens the API connection
  → first non-zero samples (audio thread) → dispatch → status Recording, recording icon, "Tink" if enabled (off by default)
fn UP   → event tap thread → dispatch → App::fn_up → FnGesture (held: stop; tap: wait for a second press)
  → App::stop_recording_and_transcribe → Recorder::stop → worker thread: resample to 16 kHz → service::run
    → Parakeet in local mode: raw audio first; empty or error → preprocessed pipeline
    → HPF → VAD trim → normalise → too short? skip
    → Online: AAC (WAV fallback) → OpenAI/Groq with the vocabulary; failure → installed local model
    → Local: LocalTranscriber (Whisper with the vocabulary as prompt, or Parakeet)
    → without subtitle credits and an echoed vocabulary (hallucination.rs); nothing left → no speech
    → optional LLM post-processing with the vocabulary
  → dispatch → Dictations queue (recording order; waits while a recording runs); a failure keeps the recording for Retry Failed Dictation
  → paste (clipboard + ⌘V into the app in front at the stop, restore once the app has read it, then the next one), keep in Recent Dictations, notices → status Idle once the queue is empty
```

## Critical Implementation Details

### Event tap (`hotkey.rs`)
- Event mask **only `flagsChanged`** — adding keyDown/keyUp makes macOS stop delivering fn events
- fn: keycode 63, flag `0x800000` (`MaskSecondaryFn`); the fn events are swallowed (callback returns null)
- Shift (keycodes 56/60) is reported on press for the hands-free gestures and passed through to the app
- Tap creation retries (10 × 2 s, then 10 s pause) — Accessibility may be granted after launch
- Re-enabled on `TapDisabledByTimeout`/`ByUserInput` and by a 30 s watchdog timer
- The callback's `user_info` is the `Arc<Inner>`; the tap thread keeps it alive
- The callback never writes files: an active tap delays every modifier event of the session, so its log lines go to a logger thread. What an event means is a pure function (`key_event`). A press of fn that is already down counts as a press, since its release got lost while the tap was disabled; whether it starts or stops anything is up to the gesture alone

### fn gestures (`app/gesture.rs`)
- Hold fn to dictate. A press shorter than 300 ms followed by a second press within 400 ms locks the recording (hands-free, square icon); the next press stops it
- Shift+fn in either order (Shift held at fn down, or Shift pressed while fn is held) also locks it; once locked, Shift alone stops it as well. With "Press 🌐 key to: Emoji & Symbols" every short fn tap opens the viewer, so Shift is the stop for users who keep that setting
- A single tap stops once the 400 ms window has passed, so taps still end as "too short"
- `Recording` starts and ends the recording together with its gesture, so the two cannot disagree and fn always stops a running recording
- Limits: 120 s while held (guards against a lost fn release), 300 s hands-free

### fn key gotchas
- **"Press 🌐 key to: Emoji & Symbols"** intercepts fn before the tap. Set it to "Do Nothing" (System Settings → Keyboard)
- **Warp** has `VoiceInputToggleKey = "Fn"` by default: `defaults write dev.warp.Warp-Stable VoiceInputToggleKey '""'`, restart Warp
- **macOS Dictation** can also interfere

### Audio
- Capture runs at the device's native format; resampling happens once at stop, off the main thread
- Each recording gets a sample buffer sized for the 300 s limit plus 10 s; the audio callback writes into it without locks or allocation and readers see the published length. Zeroed memory is mapped lazily, so the capacity costs memory only as it fills; audio beyond it is dropped and logged
- The start sound comes ~0.5 s after the microphone is live on Studio Display speakers (speaker wake-up 0.53 s, 0.11 s when already playing); waking the speaker early delays the mic instead. Hence off by default
- The microphone opens only while fn is held, so speech before it delivers audio is lost. Start-up: ~0.07 s built-in mic, ~0.5 s Studio Display mic, 1–2 s AirPods (switch from A2DP to the headset profile, exact zeros meanwhile)
- Menu → Microphone pins a device by its CoreAudio UID (`microphoneID`/`microphoneName` defaults); a disconnected choice falls back to the system default and is shown as "(not connected)"
- The recording icon (and the start sound, "Play Sound When Ready", off by default) appear only with the first non-zero samples — the moment speech is actually captured. A closed MacBook lid mutes the built-in mic to zeros
- Silent-mic check after 5 s (no samples or RMS < 0.001 → notification; AirPods mic claimed elsewhere)
- Control Center's Mic Mode (Standard / Voice Isolation / Wide Spectrum) is offered for Lowspeak too, and macOS 27 reports the chosen mode as active although capture runs through CoreAudio without voice processing. `audio.log` records RMS, peak and the active/chosen mode per recording
- The macOS input volume is stored per device and any app may change it (Teams, Zoom, Meet adjust it in calls); at 50 % the Studio Display mic left speech below the VAD minimum
- `audio/profile.rs` learns an input volume per microphone and checks in the next recording with speech whether the level followed. After two misses the volume stays alone; after 20 more recordings that would need another volume it is tried again, since two misses can also come from a speaker who changed their own loudness
- Microphone permission is requested at launch via `AVCaptureDevice`
- AAC: 48 kbit/s, the highest rate the system encoder accepts for 16 kHz mono (64 kbit/s makes writes fail with `!dat`; AVAssetWriter rejects it too). `ExtAudioFile` reserves ~23 KB of `free` space in front of the audio; `mp4.rs` removes it and shifts the chunk offsets, since upload size matters on slow links

### Parakeet (`transcription/parakeet/`)
- Port of FluidAudio 0.17.7: `coreml.rs` (MLModel/MLMultiArray wrappers), `networks.rs` (prediction and joint networks behind the `Networks` trait), `decoder.rs` (greedy TDT decoding), `chunks.rs` (long-form driver), `layout.rs` (window starts and lengths), `energy.rs` (frame energy for window starts and seam repair), `merge.rs` (token merge of overlapping windows), `seams.rs` (seam-word collapse, seam-gap repair), `text.rs` (vocabulary)
- Two deliberate departures from FluidAudio. The seam-word collapse and the gap repair act only where two windows meet: FluidAudio applies them to the whole transcript, which drops genuine words such as "Das Essen essen wir" and re-decodes every pause; the repair is capped at two decodes per seam. And a v2 window counts its frames from its mel-context frame and decodes up to its last real frame: FluidAudio stamps those tokens one frame (80 ms) late and never decodes the window's last frame. On the English seam recordings below, v2 gives the same text either way
- The speech gate for seam repair is FluidAudio's adaptive one (`energy.rs`): scaled to the recording's level between −66 and −42 dBFS, so quiet recordings are repaired too, while noise above −42 dBFS counts as speech
- `parakeet_keeps_every_word_across_window_seams` (`tests/transcription.rs`, ignored) speaks two long dictations with pauses and repeated words through macOS's `say`, in English and German, clean, 30 dB quieter and with noise above the gate, each shifted so the pauses meet the seams elsewhere. It compares the transcript with the pieces transcribed one by one; on Ultra they differ by at most two words of context ("a"/"the", "zwölf"/"12"), never a lost or doubled phrase. Parakeet itself sometimes drops the second "das" of "Das das", even within one window
- Each threshold says whether it is FluidAudio's value or Lowspeak's own tuning
- Ultra's output is verified identical to FluidAudio 0.17.7 on the test fixtures (`tests/transcription.rs`); merge logic has FluidAudio's unit tests in `chunks.rs`
- Models: `~/Library/Application Support/FluidAudio/Models/{parakeet-tdt-0.6b-v2,parakeet-ultra}/` — FluidAudio's own cache, so models it downloaded are reused. Installed = all four `.mlmodelc` bundles + `parakeet_vocab.json` present
- Ultra (`FluidInference/parakeet-ultra-coreml`) is a post-trained v3 with v3's files and decoding (FluidAudio's `isV3Family`): `JointDecisionv3.mlmodelc`, blank 8192, no mel-context, silence-aligned + end-aligned windows. v2: `JointDecision.mlmodelc`, blank 1024, 80 ms mel-context, regular windows
- Ultra replaced v3 (more accurate in all 24 FLEURS languages at the same speed). A saved `parakeet-v3` selection maps to Ultra; an existing v3 folder stays in the shared FluidAudio cache
- Compute units: preprocessor CPU only, encoder/decoder/joint CPU+Neural Engine. The first load in a program compiles for the ANE (~10 s for Ultra); CoreML caches the result per program, later loads take ~0.1 s
- The encoder takes exactly 15 s (240 000 samples). Longer audio goes through `ChunkProcessor`; never split a recording into shorter chunks yourself — words at the edges get lost
- Minimum 0.3 s audio; `max_tokens_per_chunk` 150 as in FluidAudio, logged when a window reaches it

### Whisper (`transcription/whisper.rs`)
- ggml models from `ggerganov/whisper.cpp` in `~/Library/Application Support/Lowspeak/Models/whisper/ggml-<name>.bin`
- Metal with flash attention; a 3 s warm-up on preload or prime compiles the Metal pipelines (first launch ever: up to ~30 s). The `WhisperState` is kept between dictations; each run clears it
- **Release the model before process exit** — whisper.cpp asserts in its exit-time destructors while a model is loaded. `app::shutdown` unloads (3 s timeout, then `_exit`)

### Downloads (`hf.rs`, `model_store.rs`)
- Every repository is pinned to a commit in `transcription/catalog.rs`; a new model version means a new commit there
- Parakeet: list the repo at that commit via `api/models/<repo>/tree/<commit>?recursive=true` (follows `Link` pagination), download the required bundles + root JSON files. Whisper files carry their size and SHA-256 in the catalogue
- Every file is checked against the object id git keeps for it: SHA-256 for Git LFS files, the git blob SHA-1 for small ones. A mismatch deletes the file and fails the download. Copies installed before the pinning stay accepted
- Files stream to `<name>.partial` and are renamed when complete and checked; 15 s connect timeout and 30 s without data end a stalled transfer, so cancel (set on quit) always takes effect
- Deleting a model removes only its own files; the shared Hugging Face cache in `~/.cache/huggingface` stays untouched
- `Library::under(dir, hub)` puts the models into another directory; `tests/downloads.rs` uses a temporary one

### Network
- API calls go through `NSURLSession.sharedSession`: it keeps connections alive between dictations and uses HTTP/3 (Groq/Cloudflare offer it). A fresh TLS connection per request cost ~1 s on a high-latency link
- `url_session::post` enforces a total deadline (`recv_timeout`, then `cancel`) and returns a `RequestError` (`TimedOut`, also for URLSession's own `NSURLErrorTimedOut`; `Failed` with URLSession's localised description)
- Retry waits end early when `Api::cancel` fires; `transcription::shutdown()` fires it for good when the app quits
- A `Retry-After` header sets the wait before the next attempt; one longer than 10 s ends the retries, since nobody waits that long for a dictation (Groq sends it with 429, its daily limits ask for minutes)
- OpenAI answers 429 for a rate limit and for an account without credit; the body (`insufficient_quota`, `credit_balance_exhausted`) tells them apart. No credit is `TranscriptionError::QuotaExhausted`, never retried, and a lasting `Rejection` for post-processing
- fn down sends a `HEAD` to the provider (at most every 20 s) so the connection is open when the upload starts: first request after a pause 0.61 s → 0.42 s (median, Groq)
- Microphone start-up (~0.5 s until the first samples on a Studio Display mic) is hardware-bound; `AVAudioEngine` is no faster
- Sparkle, only in the disk image, reads the feed once a day after the user allowed it on the second launch, see Updates

### Fallback to a local model
- A failed online transcription is redone by an installed local model: the one chosen for local mode, else the one with the lowest `fallback_rank` in the catalogue — Parakeet Ultra, then the largest Whisper, Parakeet v2 last (English only)
- With a fallback available the online request gets one attempt and 20 s; without, 3 attempts and 60 s each
- In online mode the fallback Parakeet model is loaded and released at launch (`LocalTranscriber::prime`), so the ANE compilation does not hit the first fallback
- One notification per failure streak; an online success re-arms it

### Text without speech (`transcription/hallucination.rs`)
- Whisper writes text into silence and noise: the credits of subtitled videos from its training data ("Untertitel im Auftrag des ZDF", "Amara.org") and, now and then, its prompt, here the vocabulary
- Online Whisper (`whisper-1`, Groq) is asked for `verbose_json`; segments with `no_speech_prob` > 0.6 and `avg_logprob` < −1 are dropped, Whisper's own rule, which whisper.cpp applies to local Whisper itself. gpt-transcribe knows no `verbose_json`
- Every transcript then loses the sentences that carry a known subtitle credit, and becomes empty if it is nothing but the start of the vocabulary in its order (two terms, or at least three of a longer list). Short thanks such as "Vielen Dank." stay: people dictate them
- An emptied transcript counts as no speech; the log notes how many characters went, never which

### Vocabulary (`config/vocabulary.rs`)
- Terms from Menu → Vocabulary, stored as a comma-separated string in the `vocabulary` default; at most 100 terms of 60 characters, `<`/`>` removed (OpenAI rejects them)
- `gpt-transcribe`: one `keywords[]` field per term. It also takes `languages[]`, never `language` (OpenAI rejects both together)
- Whisper (OpenAI `whisper-1`, Groq, whisper.cpp): the terms as `prompt`, cut at 500 characters (Whisper reads at most 224 prompt tokens); whisper.cpp gets them as tokens because `set_initial_prompt` leaks its string in whisper-rs 0.16
- The prompt ends in a full stop (`vocabulary::prompt`). Whisper takes it for the text before the recording, and after a bare list it dropped one of two sentences that begin alike. Measured on Groq with twelve German and English dictations from `say`, each prepared and encoded as the app uploads it (114 words, five-term vocabularies): Large V3 8.8 % → 3.5 % word errors and 6 → 0 dropped words, Large V3 Turbo 10.5 % → 2.6 % and 7 → 0; without any vocabulary 4.4 % and 3.5 %. `whisper_keeps_repeated_sentences_with_the_vocabulary` (`tests/online.rs`) speaks two such dictations and expects both sentences
- Post-processing: listed in the system prompt
- Parakeet hears no vocabulary; `transcription/spelling.rs` gives its text the terms' spelling afterwards, in local mode, on the raw recording and as the fallback, before post-processing. FluidAudio's boosting would need a separate English CTC model (97.5 MB) that checks each term against the audio and about 4,000 lines of rescoring; without that acoustic check the rules are strict:
  - a term counts from five letters; words are compared folded (lower case, ä as ae, letters and digits only), with a swap of neighbours as one edit
  - one edit off a term is a misspelling if the word is no real word; for a term of seven letters or more that is no word itself (Traefik, Lowspeak), also if it is one ("Trafik", Austrian for a tobacconist), since Parakeet writes unknown names as real words. Two edits only from nine letters on, and only for non-words. Words split by a space or hyphen are joined back from seven letters on ("Los Peak")
  - endings of up to two letters ("Lowspeaks") and words inside addresses, file names and identifiers (`com.lowspeak.app`) stay as written
  - real words are what the macOS spell checker accepts in the dictation language, the macOS languages or English. Its own list of spelling languages holds every language set to "Automatic by Language", and those without a dictionary accept any word, so a language counts only if it rejects a nonsense word. The check runs on the main thread, since AppKit promises no more; without an answer within 0.5 s the word counts as real
  - Measured on the twelve `say` dictations of the prompt measurement above and on the English and German README (about 12,000 words): "Träfig" and "Los Peak" are corrected, "traffic" stays (two edits, a real word); the user's own five-term vocabulary changed nothing in any of the texts, the test vocabulary only the casing of `lowspeak` inside addresses, which the identifier rule now leaves alone

### API keys
- Generic passwords in the login keychain: service `com.lowspeak.app`, account = provider. Every build is signed with a stable identity (see Signing), so updates read them without asking; a test binary that reads them (`tests/online.rs`) makes macOS ask once per build
- The key file of earlier versions (`~/Library/Application Support/Lowspeak/.api-key`) is moved at launch and deleted only after every key reads back; until then keys are still read from it
- `LOWSPEAK_API_KEY_FILE` names a key file to use instead of the keychain (tests)
- Provider by prefix: `sk-` = OpenAI, `gsk_` = Groq; API error bodies are redacted before logging

### Post-processing
- Groq first (faster), else OpenAI; 8 s timeout; on any failure the raw text is pasted
- The transcript goes to the model between `<transcript>` tags as data, so spoken instructions cannot pose as the prompt. An answer that is cut off (`finish_reason` other than `stop`), empty, or more than twice as long as the transcript plus 40 characters counts as failed
- Trailing line breaks are stripped from every pasted text; in a terminal they would run the line
- Refusals that persist (every 4xx except 408 and 429, and a missing key) bring one notification until post-processing succeeds again; timeouts, 408, 429 and 5xx stay in the log
- Models: OpenAI `gpt-4o-mini`, Groq `openai/gpt-oss-120b` with `reasoning_effort` "low" (`ApiProvider::post_processing_model`; Groq retires models, `GET /openai/v1/models` lists the current ones)
- Frontmost app is captured when recording stops and selects the formatting hint

### Interface language (`i18n/`)
- Menu, dialogs and notifications use the dictation language (`language` default); auto-detect follows the macOS language order, else English. Logs stay English
- One `Texts` static per language: a missing field does not compile; texts with values are closures, so each language handles its own plurals
- New UI text: add a field to `Texts` and fill it in all 35 language files; `tests/menu.rs` checks English and German titles and opens the Quick Reference in every language
- English is the source text; the other 34 languages are machine translations that no native speaker has reviewed
- The languages are splat's. Chinese (Traditional) and Portuguese (Portugal) are variants for the interface and post-processing; Whisper gets `zh` and `pt` (`Language::code`), gpt-transcribe gets `zh-tw` for Traditional Chinese (`Language::code_for`)
- Auto-detect maps the macOS language: Chinese with `Hant`, or from Taiwan, Hong Kong or Macao, is Traditional; Portuguese with a region other than Brazil is European
- The Language menu lists every language under its own name (`Language::display_name`), whatever the interface language
- `Info.plist` declares the 35 languages (`CFBundleLocalizations`, xtask's `LOCALIZATIONS`). Without them macOS shows the texts of frameworks such as Sparkle and AppKit in English only, even though Sparkle brings its own translations. Those texts follow the macOS language (or the one set for Lowspeak in System Settings › General › Language & Region), Lowspeak's own the dictation language. Sparkle has no Hindi, Indonesian or Malay and shows English there
- `resources/<language>.lproj/InfoPlist.strings` translates `NSMicrophoneUsageDescription`, the app's words in the microphone prompt. The Accessibility prompt has no such text: macOS shows its own (tccd knows no purpose string for it), so `NSAccessibilityUsageDescription` stays untranslated
- macOS 27 renamed Privacy & Security › Accessibility to Device Control and Data Access. `Texts` holds both names as Apple translates them (`accessibility_list`, `device_control_list`); `Texts::accessibility_setting` picks the one of the running system

### README
- `README.md` is the English source; `assets/readme/<folder>/README.md` holds it in every other interface language, in the folders Splat uses (`pt_BR`, `pt_PT`, `zh-Hans`, `zh-Hant`, the rest by language code)
- Every README carries the same language bar, links the download of the latest release and uses the menu texts of `src/i18n` and Apple's own terms for macOS; a change to the English README goes into all 34 translations
- `cargo test -p xtask readme -- --nocapture` lists what is missing: a README per interface language, the complete language bar, the download link, relative links that exist and in-page links that match a heading

### Menu and Human Interface Guidelines
- English menu items use title-style capitalization; items that ask for more input end in `…` (German ` …`), never `...` — `i18n` tests check the ellipsis in every language
- Toggles show the item's checkmark state, not a `✓` in the title; actions start with a verb ("Download …", "Delete …")
- Model groups in a submenu are `NSMenuItem::sectionHeaderWithTitle` headers (macOS 14), not indented titles
- A provider without a key still lists its models, disabled, followed by "Set API Key…"
- With Sparkle, Check for Updates…, Check for Updates Automatically and Automatically Download and Install Updates follow Open at Login, as in splat's app menu, in splat's translations
- The menu ends with Help (Quick Reference, Report Problem…, Suggest Feature…, Lowspeak on GitHub), About Lowspeak and Quit Lowspeak (⌘Q)
- Notifications put the event in the title; macOS shows the app's icon itself. Errors during dictation stay notifications, not alerts, since an alert would take the focus from the text field the dictation goes to
- The status item images are template images with the accessibility description "Lowspeak"
- The app icon must follow Apple's macOS template (824 px body on a 1024 px canvas); full-bleed icons get a grey frame on macOS 26

### Help menu (`feedback.rs`)
- Links go to `https://github.com/sventmueller/lowspeak`: issues with `.github/ISSUE_TEMPLATE/bug.yml` (version and macOS filled in from the query by field id), discussions in the `ideas` category

### Model catalogue (`models.rs`)
- `LocalModel::spec` holds each model's name, download size, language note for the menu and fallback rank; `catalog::engine` its engine (Whisper file with size and SHA-256, or Parakeet version) and pinned repository. A new model is one variant plus an entry in each
- `stored_enum!` generates `ALL`, `raw_value` and `from_raw` for the settings enums, so `ALL` cannot miss a variant; earlier spellings follow `|` (`"parakeet-ultra" | "parakeet-v3"`)

### Errors
- One error type per layer: `RequestError` (URLSession), `TranscriptionError` (pipeline), `PostProcessError`, `recorder::StartError`; `anyhow` only inside the engines and for downloads, converted explicitly at the boundary
- HTTP statuses are classified once (`error::StatusClass`) for transcription and post-processing alike
- A 404 for the transcription model becomes `TranscriptionError::ModelRetired`, whose notification names the provider and the model; a missing post-processing key names both providers, since either works
- Notifications show translated texts (`user_facing_description`, and fixed texts for download, deletion, key and login item failures), never raw API bodies, error chains or paths; the details go to the log
- A failure whose recording is kept adds the hint to Retry Failed Dictation to its notification
- A failed resampling (`TranscriptionError::Audio`) and a failed ⌘V (`Pasted::Failed`, text left on the clipboard) reach the user as notifications

### Settings
- `NSUserDefaults` domain `com.lowspeak.app` (keys `mode`, `localModel`, `onlineModel`, `language`, `postProcessingMode`, `preprocessingEnabled`, `startSound`, `microphoneID`, `microphoneName`, `vocabulary`); Sparkle keeps its own `SU…` keys there, such as `SUEnableAutomaticChecks` and `SUAutomaticallyUpdate`
- `policy::reconciled` falls back to an available provider/installed model when the saved one is gone

### Clipboard
- All pasteboard items and types are saved before pasting. The dictation is put on the pasteboard through an `NSPasteboardItemDataProvider`, so Lowspeak learns when an app reads it; the old content comes back 500 ms after the first read, or after 10 s if nobody reads, unless another app changed the clipboard meanwhile (change count). The next queued dictation is pasted only after that, otherwise it would save the previous dictation as the content to restore
- The dictation carries `org.nspasteboard.TransientType`, so clipboard history apps that follow nspasteboard.org skip it. One that ignores the marker and reads first starts the 500 ms early
- Both ⌘V events are created before either is posted, so a failure cannot leave a pressed key behind
- Without Accessibility permission, or when the ⌘V keystroke cannot be created, the text stays in the clipboard and a notification says so
- The paste compares the process in front with the one in front when the recording stopped; another app means no ⌘V, the text stays on the clipboard and Dictation Not Pasted says so. Without a process at either end the paste goes ahead
- A space follows every pasted dictation, so the next one does not run into it (`delivery::pasted`); not after Chinese or Japanese characters and punctuation, which take none between sentences. Thai and Korean do get one
- Menu → Recent Dictations keeps the last 10 texts in memory only (gone on quit), without the space; a click copies one to the clipboard

## Build & Deploy

```bash
make                      # lists the entry points below
make check                # formatting, clippy without warnings, all tests that need no model, key, network or microphone
make build                # cargo xtask bundle
make deploy               # cargo xtask deploy
make release              # make check, then cargo xtask dmg: the notarized release in dist/
make universal            # the program for Apple Silicon and Intel, as the disk image carries it
make test-intel           # the tests as Intel code under Rosetta
```

```bash
cargo xtask bundle        # target/bundle/Lowspeak.app, signed for this Mac
cargo xtask deploy        # bundle, quit the running app, replace the installed copy, launch it, then the DMG
cargo xtask dmg           # dist/Lowspeak-<version>.dmg, signed with the Developer ID and notarized; see Distribution
cargo xtask icon          # regenerate assets/AppIcon.icns from assets/icon-1024.png (resvg render of assets/icon.svg)
cargo xtask signing-identity  # once per Mac: local certificate so updates keep the permissions
# add --debug for a debug build
```
- `deploy` installs to the existing copy under `/Applications` (found via Spotlight), else `/Applications/Lowspeak.app`; the previous copy goes to the Trash (`trash`: Homebrew or macOS 15+)
- `deploy` then packs the same bundle as `target/bundle/Lowspeak-<version>.dmg`, not notarized: for testing on another Mac, which asks before opening it
- `MACOSX_DEPLOYMENT_TARGET=14.0` is set in `.cargo/config.toml`
- `target/` may be a symlink to another volume to keep the build output off the system volume; Cargo follows it
- `rust-toolchain.toml` pins the Rust version for rustup and CI; Homebrew's Rust ignores it

### Licenses
- Lowspeak is `MIT OR Apache-2.0` (`LICENSE-MIT`, `LICENSE-APACHE`, `[workspace.package]` in `Cargo.toml`)
- `bundle` writes `Contents/Resources/Acknowledgements.txt`: Lowspeak's licenses and the license text of every crate `cargo tree` finds in the program, each text once under the components it covers, plus whisper.cpp (built from the sources inside `whisper-rs-sys`), FluidAudio (`src/transcription/parakeet/LICENSE-FluidAudio`) and, in the disk image, Sparkle
- Of alternatives a crate offers, MIT is taken where it can be; a crate that names MIT without shipping its text gets Lowspeak's MIT terms with the authors from its manifest
- A dependency whose license text xtask does not recognise stops the build with its name; `cargo test -p xtask` finds it first
- The Parakeet module is a translation of FluidAudio's Swift code; Apache-2.0 asks that the license goes along and that the module says so, which its doc comment does

### CI
- `.github/workflows/ci.yml` runs `make check` on a macOS runner for every push to `main` and every pull request; the Intel job runs the tests as Intel code without the window tests (`tests/menu.rs`, `tests/app.rs`, skipped by `LOWSPEAK_SKIP_WINDOW_TESTS`), since that runner draws windows a hundred times slower. `make test-intel` runs them under Rosetta. Both jobs stop after 45 minutes. Signing, notarisation and the `#[ignore]` tests need the developer's keychain, keys, models or microphone and run only locally

### Version
- The app has one version, `major.minor.build`, in `[workspace.package] version` of `Cargo.toml`: the version of the latest build. Both crates take it with `version.workspace = true`, `Cargo.lock` records it for both, and there is no other copy. `xtask` writes it into `CFBundleShortVersionString` and `CFBundleVersion`, the feed and the image names
- `deploy` and `dmg` raise the build number before they build and commit `Cargo.toml` and `Cargo.lock` alone as "Raise the version to <version>" once everything succeeded. A failed or interrupted run (Control-C included) puts both files back. Both stop before building if either file differs from the last commit in anything but the version, since that commit carries nothing else. `bundle`, `universal` and debug builds take the version as it is
- Major and minor are raised by hand: set the version to `1.1.0` without committing, and the next `deploy` or `dmg` builds and commits exactly that
- At runtime `util::version::app_version` is the version compiled in from `Cargo.toml` (`CARGO_PKG_VERSION`), inside a bundle and outside, for the About panel, the problem report, the download User-Agent and the launch line in `appstate.log`
- `make check` fails when a version departs from it: a `VERSION` file, a crate with a version of its own, `Cargo.lock` at another version (the tests run with `--locked`), an Info.plist with another one, or a feed in `dist/` that offers a version past it or does not match the notes beside it

### Distribution
`cargo xtask dmg` (or `make release`, which runs `make check` first) builds a release, signs it with the Developer ID, notarizes the app with Apple and staples the ticket, packs it into a compressed, read-only disk image with a link to Applications, signs, notarizes and staples the image as well and checks the result with Gatekeeper (`spctl`). The app carries its own ticket so that a copy taken out of the image opens offline on first launch too; the two rounds with the notary service take a few minutes each. Only an image that passed every step becomes `dist/Lowspeak-<version>.dmg`, next to `dist/Lowspeak-<version>.md` with the notes and `dist/appcast.xml`, the update feed; older ones go to the Trash and the raised version is committed. A failed run leaves `dist/`, `Cargo.toml` and `Cargo.lock` as they were. It needs:

- a "Developer ID Application" certificate in the keychain
- a saved login for Apple's notary service with an app-specific password, created once per Mac with `xcrun notarytool store-credentials notary --apple-id <Apple ID> --team-id <team ID>`; splat uses the same profile
- the private key that signs updates, in the login keychain. Sparkle's `generate_keys` created it for splat, and Lowspeak signs with the same one, as Sparkle recommends one key per developer; its public half is `UPDATE_KEY` in `xtask/src/updates.rs` and inside every installed copy, which accepts only updates signed with it. splat's development guide says how to back it up and move it to another Mac. Without it, installed copies can never be updated again
- `RELEASE_NOTES.md` with what this release brings; `dmg` stops if it is empty or still holds the notes in `dist/`. The update dialog shows the notes above a line on how to report a problem
- the same notes in the 34 other interface languages as `release-notes/<language>.md`, each new since the previous feed. The feed carries them with `xml:lang`, and Sparkle shows the one in the language macOS picks for the app, with the report line in that language (`REPORT_LINES` in `xtask/src/release.rs`). Copies up to 1.0.1 declare no languages and show the English notes

If one of them is missing, `dmg` stops before building. On the first run, macOS asks whether Terminal may control the Finder, which lays out the disk image window. `dmg` then reads the icon positions Finder stored in the image and stops if they are not the intended ones, as when Finder shows hidden files (⇧⌘. hides them) or lacks the permission; `deploy` packs its image with Finder's default window instead.

The images are not committed (`.gitignore`); the notes and the feed are. The download link in the README points at `Lowspeak.dmg` in the latest GitHub release, so each release carries a copy under that name: `cp dist/Lowspeak-<version>.dmg target/Lowspeak.dmg`, then `gh release create v<version> dist/Lowspeak-<version>.dmg target/Lowspeak.dmg dist/appcast.xml --notes-file dist/Lowspeak-<version>.md`. Creating the release publishes the update: installed copies read the feed from the latest release, and its download link points at `Lowspeak-<version>.dmg` of that release, so pushing to `main` alone offers nothing.

Last, the Homebrew cask: set `version` and `sha256` (`shasum -a 256 dist/Lowspeak-<version>.dmg`) in `Casks/lowspeak.rb` of [sventmueller/homebrew-tap](https://github.com/sventmueller/homebrew-tap), push it to `main` and check it with `brew audit --cask --online sventmueller/tap/lowspeak` and `brew livecheck --cask sventmueller/tap/lowspeak`. Copies from Homebrew update themselves through Sparkle as well (`auto_updates true`); the cask decides what `brew install` and `brew upgrade` fetch. Its `zap` leaves `Application Support/Lowspeak/Signing` alone, the local signing identity of a developer's Mac.

### Updates
Only the disk image carries the updater, [Sparkle](https://sparkle-project.org), which the build downloads once into `target/` from its GitHub release and checks against the checksum in `xtask/src/updates.rs`. Local builds have none: an update must not replace a build of your own. Sparkle's XPC services are left out, since only a sandboxed app needs them, and its helpers are signed inside out before the app. The hardened runtime loads the framework only when it carries the app's Team ID, which the Developer ID signature gives it.

- `app/updates.rs` loads `Sparkle.framework` from the bundle at run time, so the program links nothing of it and runs the same without it; the menu then shows no update items
- Sparkle asks on the second launch whether it may check once a day; the choice and the two update items of the menu are Sparkle's settings
- A menu bar app is always in the background, so Sparkle shows the update a scheduled check found behind the other windows, except right after launch. Lowspeak implements Sparkle's gentle reminders: a dot on the status item and a badge on Check for Updates…, which brings the update to the front, until the user turns to it
- Sparkle installs an update when the app quits, also with the `_exit` of `app::shutdown`: its installer waits for the process to end, not for the termination notification

The disk image is a universal binary for Apple Silicon and Intel; other builds are for the host processor alone. Homebrew's Rust ships the standard library for the host processor only, so `dmg` builds through rustup, which installs the toolchain and targets of `rust-toolchain.toml` on first use, joins the two programs with `lipo` and stops if either half is missing. `make universal` builds only the program, into `target/universal/`.

- The universal build has a target directory of its own (`target/universal/`): whisper-rs-sys hands every `GGML_*` environment variable to whisper.cpp's CMake but does not rebuild when one changes, so it must not share output with the builds for this Mac
- `GGML_NATIVE=OFF` for both halves. Otherwise whisper.cpp is compiled with `-mcpu=native` for the build Mac's chip, and a program built on an M3 can stop with an illegal instruction on an M1. The x86_64 half enables SSE4.2, AVX, AVX2, BMI2, FMA and F16C, which every Intel Mac with macOS 14 has; cross-compiling would otherwise switch them off
- With macOS 14 as deployment target, whisper.cpp's Metal code calls `__isPlatformVersionAtLeast` for its `@available` checks. That lives in clang's runtime library, which rustc does not link, so `build.rs` links `libclang_rt.osx.a` from `xcrun clang --print-resource-dir` as a static library: unlike a link argument, which reaches only this crate's own programs, a library also reaches the program of a crate that depends on this one
- On Intel, Whisper runs on the CPU (`use_gpu` only on aarch64): ggml's fast Metal kernels need an Apple GPU. Parakeet's CoreML models fall back from the Neural Engine to the CPU by themselves
- `make test-intel` (`cargo xtask intel-tests`) runs the tests of `make check` as x86_64 code, which Rosetta runs on Apple Silicon, built with the same settings as the universal program. CI runs them on an Intel runner as well

### Signing
- `bundle` and `deploy` sign with the first available identity: "Developer ID Application", "Apple Development", the local "Lowspeak Local Signing" identity, else ad hoc. `dmg` requires the Developer ID
- `cargo xtask signing-identity` creates the local identity once: a self-signed certificate in its own keychain `~/Library/Application Support/Lowspeak/Signing/signing.keychain-db` (password in `keychain-password` next to it, mode 0600). The login keychain, its search list and trust settings stay untouched; `codesign --keychain` finds the identity
- Hardened runtime + `assets/Lowspeak.entitlements` (audio input, network client, Apple Events)
- **Accessibility and microphone permissions are tied to the designated requirement.** With any certificate it is `identifier "com.lowspeak.app" and certificate leaf = H"…"` and survives rebuilds; ad-hoc builds pin the cdhash, so every install needs new permissions
- `security find-identity -v -p codesigning` lists Apple identities

## Tests
```bash
make check                                             # what CI runs
cargo test --release                                   # unit and property tests, pipeline with substitutes, menu, app
cargo clippy --release --all-targets --workspace       # lint rules in Cargo.toml; must pass without findings
cargo test --release --test transcription -- --ignored # installed models; filter with `parakeet` or `whisper`
cargo test --release --test recording -- --ignored     # the default microphone; the terminal needs microphone access
cargo test --release --test downloads -- --ignored     # Hugging Face listing, Whisper tiny (75 MB) and Parakeet Ultra (630 MB) downloads
cargo test --release --test online -- --ignored        # OpenAI and Groq requests with the stored keys, incl. vocabulary and repeated sentences (speaks through `say`)
cargo test --release --test fallback -- --ignored      # invalid key → local Parakeet Ultra takes over
cargo run --release --example transcribe -- tests/fixtures/builtin.wav parakeet-ultra
```
- `tests/menu.rs` and `tests/app.rs` run without the test harness, because AppKit needs the main thread. `tests/app.rs` runs `App` with substitutes for `Platform` and `Background`: dictations held and locked, silence, a crashing model, a failing recorder, the level check after five seconds, every menu action, keys stored and removed, downloads done, failed, cancelled and crashed, deletion, calls from other threads and from inside the app's own work, and quitting during a download. What stays untested is `launch()` with the real Mac, the forced exit when a model does not let go, and `platform::Mac`
- `tests/dictation.rs` drives `dictation::Dictation` with a recorder and a transcriber in place of the microphone and the models: event order, texts in recording order, cancelling while recording and while transcribing, one recording at a time, failures, the recording limit, missing keys and texts by language tag; `tests/log_dir.rs` a host's own log directory
- Tests that need models, keys, the network or the microphone are `#[ignore]` with the reason and fail when run without what they need
- Property tests (`proptest`) cover the MP4 and WAV parsers and the chunk merge; a failure leaves its seed in `proptest-regressions/`
- Seams for tests without hardware or network: `State` (app decisions), `Platform` and `Background` (what `App` carries out), `ModelLoader` (model thread), `Networks` and `WindowDecoder` (Parakeet decoding), `Library` and `test_server` (downloads), `Api::retry_delay` (retries without waiting)
- Release profile: whisper.cpp and the resampler are far too slow unoptimised (dependencies use opt-level 3 in dev too)

## Debugging

### Log files (`~/Library/Application Support/Lowspeak/`)
Everything run through Cargo (tests, examples, `cargo run`) logs to `target/logs/` instead: `.cargo/config.toml` sets `LOWSPEAK_LOG_DIR`. `open` passes its environment on to the app, so `deploy` removes the variable before launching it.
- `hotkey.log` — event tap, fn events
- `appstate.log` — recording/transcription flow, models, notifications
- `audio.log` — devices, capture, compression
- `crash.log` — fatal signals, panics, uncaught Objective-C exceptions; every launch writes "Crash reporter installed", and `appstate.log` notes crashes of the session before
- Timestamps carry milliseconds, so the latency of each step can be read off the logs: `audio.log` "Microphone live … after the start" (fn down to the first sound), "Encoded AAC in …"; `appstate.log` per dictation "audio ready … after the recording stopped" (stop and resampling), "Prepared the recording in …", "transcribe took …" (encoding and the request, or the local model), "Post-processing took …", and "Dictation N pasted … after the recording stopped", which splits the whole wait into audio, transcription and waiting for the paste queue
- macOS crash reports: `~/Library/Logs/DiagnosticReports/Lowspeak-*.ips`

### Common issues
| Issue | Cause | Fix |
|---|---|---|
| fn key not detected | Emoji picker intercepts fn | "Press 🌐 key to: Do Nothing" |
| fn key not detected | Warp steals fn | `defaults write dev.warp.Warp-Stable VoiceInputToggleKey '""'` + restart Warp |
| AXIsProcessTrusted: false | Signature identity changed (e.g. first build with a new certificate, or ad hoc) | Remove and re-add Lowspeak in Privacy & Security → Accessibility |
| App quits right after start | Another instance with the same bundle ID runs | Quit the other instance (`appstate.log`: "Another instance already running") |
| No notifications from `cargo run` | Unbundled binary has no bundle ID | Use `cargo xtask bundle`/`deploy` |

## Conventions
- Code, identifiers, commits in English
- Comments only where knowledge is missing that the code cannot show: a library's behaviour the call does not reveal, a legal or domain requirement, why the obvious solution fails. Usually one sentence; no paraphrase of the code, no history
- Log through `flog!(filelog::APP, …)` — stdout is invisible when launched via `open`. Log files stay open; rotation follows the size written, and every 64 lines the file is checked for having been deleted
- Every `unsafe` block has a `// SAFETY:` comment, and integer conversions that can lose values go through `try_from` or `util::numeric`; clippy enforces both
- A new dependency needs a license that `xtask/src/licenses.rs` recognises (see Licenses)
- Bundle ID: `com.lowspeak.app`
- No runtime dependencies besides system frameworks
