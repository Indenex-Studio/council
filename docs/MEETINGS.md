# Meeting capture — design

Status: design only (2026-12-18, revised the same day after the user's answers). Nothing is built yet.

Goal: record day-job meetings **without installing anything on the work laptop**, transcribe them on
this computer with who-said-what, and land the results in Council: a Meetings view, summary +
decisions + action items in Knowledge, side ideas in the parking lot. Everything stays local: no cloud
services, no API keys, no calls to api.openai.com or api.anthropic.com.

**Known setup** (user's answers): the work laptop is a **Mac** (MDM-managed, blocks VPNs); the employer
**allows recording**; the user wears **AirPods**; spare machines available as the recorder: a **Linux
laptop** and a **MacBook Neo** (A18 Pro, 8 GB, two USB-C ports, 3.5 mm headphone jack).

---

## 1. Recommendation in one paragraph

Leave the AirPods paired to the work Mac exactly as today (Apple's own call quality, no added latency)
and **tap a copy of the meeting audio** with a macOS built-in feature: a **Multi-Output Device** in
Audio MIDI Setup that plays to the AirPods *and* to the Mac's headphone jack at the same time. A 3.5 mm
cable carries that copy into a USB audio interface on the **Linux laptop**, which acts as the recorder.
A mic on the same interface records the user's own voice (AirPods are in-ear, so it hears only the
user). The result is two clean tracks — "them" (the meeting) and "me" (the user) — sample-aligned in
one stereo FLAC. The Linux laptop uploads it to Council when the meeting ends. Nothing new is plugged
into the work Mac except a cable into its own headphone jack; no new USB or Bluetooth device appears.
Council then transcribes each track with its existing Whisper large-v3, diarizes only the "them"
track with **sherpa-onnx**, recognizes recurring colleagues by voiceprint, and summarizes with a
**local LLM** (llama.cpp on the RX 9070 XT via Vulkan) — not Claude/Codex, since those calls leave the
machine. The Raspberry Pi is no longer needed; a Pi USB-gadget box stays as an alternative (§2.3).

Before buying anything, run the 30-minute **Phase 0** test (§11) with a spare 3.5 mm cable.

---

## 2. Capture options for a Mac + AirPods

### 2.1 What can and can't play the "recorder" role

| Machine | Can it pretend to be a USB headset (USB gadget)? | Can it record a line-in + mic and upload? |
|---|---|---|
| **Linux laptop** | Almost certainly not: x86 laptops rarely have a USB device controller. Check: `ls /sys/class/udc` — empty means no. | **Yes** — runs the same PipeWire recorder daemon the Pi design had. **Recommended recorder.** |
| **MacBook Neo** | No — macOS has no USB audio device mode. | Yes, but needs a small macOS recorder (CoreAudio/`ffmpeg`), a second code path to maintain. Fallback recorder. Its own headphone jack is a headset (mic-level) input, so it still needs a USB interface for a line-level signal. |
| Raspberry Pi 4 | Yes (UAC2 gadget; macOS supports UAC2 with its built-in driver) | Yes |
| Desktop running Council | No | Yes — if the work Mac sits at the desktop, record straight into it and skip the upload. |

### 2.2 Ways to get "them" out of the work Mac

| | **A. Multi-Output → headphone jack → cable** (recommended) | B. Multi-Output → Pi USB gadget | C. AirPlay to the Linux laptop (shairport-sync) | D. Mac output → recorder → AirPods via Bluetooth |
|---|---|---|---|---|
| New device on the work Mac | None (its own jack) | A USB audio device ("Council Capture") | An AirPlay receiver on the network | None (jack) |
| Admin rights | None expected — Audio MIDI Setup is a built-in app; verify in Phase 0 | None (class driver); device-control policy could block it | None; MDM may restrict AirPlay | None |
| AirPods call quality | Unchanged (paired to the Mac) | Unchanged | Unchanged | Worse: Linux ↔ AirPods is SBC/AAC for listening, 16 kHz HFP if the AirPods mic is used, +150–250 ms |
| Works? | Yes — Apple and MacRumors/OWC document Multi-Output with AirPods + headphone jack | Yes, in principle | **No**: macOS drops AirPlay devices from a Multi-Output Device once it's the active output; AirPlay alone has ~2 s delay, unusable for calls | Yes but laggy |
| Separate tracks | Yes (line-in = them, mic = me) | Yes | — | Yes |
| Extra cost | ~$25–110 (see §3) | ~$80 (Pi + mic) | $0 | ~$30 |
| Verdict | **Use this** | Alternative if a cable to the laptop is awkward | Rejected | Rejected |

### 2.3 Caveats of the Multi-Output route (test all in Phase 0)

- **Volume keys**: a Multi-Output Device has no master volume, so the Mac's volume keys likely stop
  working while it's selected. Set the jack to a fixed level in Audio MIDI Setup; adjust what you hear
  with the AirPods' own controls (stem swipe on Pro 2) or the meeting app's volume. Verify.
- **Clock and drift**: make **External Headphones** the clock (primary) device and tick **Drift
  Correction** on the AirPods; Bluetooth outputs crackle when they're the master.
- **AirPods mic in call mode**: when the meeting app uses the AirPods mic, the AirPods switch to their
  call profile. Check that the Multi-Output keeps playing to them. If it glitches, use the Mac's
  built-in mic as the meeting input instead: the AirPods stay in high-quality listening mode, and the
  recorder's mic still captures "me".
- **Automatic switching**: if the AirPods hop to the iPhone, they drop out of the Multi-Output Device.
  Turn off "Connect to This Mac: Automatically" or just reconnect.
- **Per-app selection**: pick the Multi-Output Device as the *speaker* in Zoom/Teams/Meet (or as the
  system output). The apps remember it.
- **Ground loop**: if both laptops are on their chargers, a hum can appear on the line-in. Run either
  one on battery or put a ground-loop isolator in the cable.
- **Levels**: the headphone jack is much hotter than a mic input. Feed a **line** input (interface) or
  use an attenuating cable if you use a cheap dongle's mic input.

---

## 3. Parts list (Option A)

Prices are rough US street prices; check before buying. Nothing has been ordered.

**Tier 1, cheapest (~$25–40)** — fine to start with:

| Part | Approx. | Note |
|---|---|---|
| 3.5 mm TRS ↔ TRS cable, 1–2 m | $5–8 | Work Mac jack → recorder |
| USB-C sound card with a 3.5 mm mic input (UGREEN, Sabrent…) + −25/−30 dB attenuating cable | $10–15 + $8 | Line-level "them" into a mic input; mono is fine for "them" |
| Ground-loop isolator (3.5 mm) | $8–12 | Only if you hear hum |
| "Me" mic | $0 | Linux laptop's built-in mic (fans/keyboard audible but Whisper copes) |

Drawback: two separate audio devices = two clocks; PipeWire resamples them together, good enough.

**Tier 2, better (~$90–150)** — one interface, one clock, a proper mic:

| Part | Approx. | Note |
|---|---|---|
| 2-input USB audio interface (e.g. Behringer UMC202HD, Focusrite Scarlett Solo) | $70–120 | Input 1 = line "them", input 2 = mic "me"; both on one clock |
| Dynamic or lavalier mic for "me" (XLR dynamic, or a 3.5 mm lav with an adapter) | $20–40 | A dynamic mic near the mouth rejects keyboard/room noise |
| 3.5 mm → 1/4" TRS cable + ground-loop isolator | $15–20 | |

If the Pi box (Option B) is ever wanted instead: Pi 4 2 GB, high-endurance microSD, passive case,
USB-C data cable, USB mic — about $80–110.

---

## 4. The recorder (Linux laptop)

```
 work Mac ── Multi-Output Device ──▶ AirPods (unchanged, Bluetooth)
                      └────────────▶ headphone jack ──3.5 mm──▶ interface in 1  ("them")
                                                   user's voice ─▶ mic ─▶ interface in 2  ("me")
                                                                         │
                                          Linux laptop: council-capture daemon (PipeWire)
                                          stereo FLAC, L=them R=me, 48 kHz + JSON sidecar
                                          spool: ~/.local/share/council-capture/
                                                                         │ (LAN / Tailscale)
                                                                         ▼
                                          POST /api/upload/meeting → Council on the desktop
```

- **Daemon**: a small standalone program (Rust, sharing code with Council where useful) installed on
  the Linux laptop as a user systemd service. The same program runs on a Pi if Option B is ever built.
- **Arm/disarm**: disarmed by default. Armed from a tray icon / keyboard shortcut on the Linux laptop,
  or from Council (phone or desktop) through the paired connection. A visible "recording" indicator
  while armed.
- **Segmentation**: while armed, a file starts when the "them" line carries sound and ends after
  3 minutes of silence on both tracks, or on disarm. Files under 60 s are dropped.
- **Sidecar**: start time, duration, device name, which channel is which, input levels.
- **Upload**: retries until Council confirms the SHA-256, then deletes the local copy.
- **The MacBook Neo** as a fallback recorder: same file format and upload, via a tiny Swift or
  `ffmpeg`-based script. Only worth writing if the Linux laptop is unavailable.
- **Desk shortcut**: if the work Mac is at the desktop, Council records directly from an interface on
  the desktop (same daemon code inside Council) and skips the upload.

---

## 5. Getting audio into Council

Two ways in, one pipeline:

1. **Upload endpoint** (recommended): a new `POST /api/upload/meeting` route next to the existing
   `upload_voice` / `upload_visual` in `src-tauri/src/remote/mod.rs`. The recorder pairs once like any
   Council Remote device (one-time code), but its key gets an **upload-only scope**: it may only call
   this route, never `/api/invoke`. That needs a `scope` column on paired devices.
   Remote listens on 127.0.0.1 only; the recorder reaches it through `tailscale serve`, like phones
   do (Tailscale runs on the Linux laptop, never on the work Mac). An optional LAN listener bound to
   one interface is the alternative; open question.
2. **Watched inbox folder**: `data/meetings/inbox/`. Any audio file dropped there (a phone recorder, a
   manual recording) is imported. A stereo file is treated as
   L=them/R=me only if it carries the recorder's sidecar or the user ticks "two-track" on import.

Storage: `data/meetings/<id>/audio.flac` + rows in SQLite. Audio auto-deletes after N days
(default 30, Settings → Meetings); transcripts stay until deleted.

---

## 6. Transcription

Reuse `voice.rs`'s model and context (Whisper large-v3, whisper-rs 0.16, Vulkan, flash-attn). Changes:

- **Long audio**: `transcribe` caps at 10 minutes and joins text. Meetings need a new
  `transcribe_long` that: resamples 48 kHz → 16 kHz, splits on silence with a VAD (whisper.cpp's
  built-in Silero VAD if whisper-rs exposes it; otherwise sherpa-onnx's Silero VAD, which we'll link
  anyway for diarization) into ≤ 30 s–10 min chunks, and keeps **segment timestamps**
  (`segment.start_timestamp()/end_timestamp()`, token timestamps on).
- **Per track**: transcribe "me" and "them" separately, then merge segments by start time.
  Silence on one track costs nothing because VAD skips it.
- **Hints**: initial prompt from the meeting title + known speaker names + a per-project glossary
  (Settings → Meetings → "Words to spell right").
- **Speed**: expect large-v3 on the 9070 XT to run many times faster than real time; a one-hour meeting
  should take a few minutes, but this must be measured (Phase 3). `large-v3-turbo` is the fallback if it
  is too slow. Jobs run one at a time in the background with progress events; dictation keeps priority.
- **Language**: currently hard-coded `en`; meetings get a per-meeting language (default from settings,
  "auto" allowed).

---

## 7. Speaker diarization

With two tracks, half the problem disappears: everything on the "me" track is the user. Only the
"them" track needs diarization, and only when more than one remote person speaks.

| Option | License (code / models) | Runs on | Fit for Council | Verdict |
|---|---|---|---|---|
| **sherpa-onnx** offline diarization: pyannote segmentation-3.0 (ONNX) + 3D-Speaker (CAM++/ERes2Net) or WeSpeaker embeddings, clustering | Apache-2.0 / segmentation-3.0 MIT; 3D-Speaker Apache-2.0; WeSpeaker VoxCeleb weights reportedly CC-BY-4.0 (verify) | CPU (ONNX Runtime); ~1–2 min per hour of audio on a desktop CPU (to measure) | Official `sherpa-onnx` Rust crate (static link) — no Python, no GPU contention with Whisper; models are plain files from k2-fsa's GitHub releases, fetched once + SHA-256-checked like the Whisper model | **Recommended** |
| pyannote.audio 4 + `speaker-diarization-community-1` | MIT code; pipeline CC-BY-4.0; **gated on Hugging Face** (account + token to download, offline after) | PyTorch; CPU OK, GPU via ROCm (RDNA4 support is recent) | Python sidecar process; best accuracy of the open options | Upgrade path if sherpa-onnx accuracy is not good enough |
| whisper-diarization (faster-whisper + NeMo) | BSD/Apache mix; NeMo models vary | CUDA-oriented (CTranslate2 has no official ROCm) | Duplicates Whisper; heavy | No |
| NVIDIA NeMo Sortformer / MSDD | Some models non-commercial or NVIDIA licenses | CUDA | ≤ 4 speakers, NVIDIA-first | No |
| whisper.cpp tinydiarize (`-tdrz`) | MIT | — | Only `small.en`, marks turns not identities | No |

Alignment: each Whisper segment from the "them" track gets the diarization speaker with the largest
time overlap; segments that straddle a turn are split at word timestamps.

### Recognizing recurring speakers

- For each diarized speaker, average its embeddings into a centroid (same embedding model).
- Compare with stored **voiceprints** (`meeting_voices`: name, centroid, sample count) by cosine
  similarity. Above a threshold (start ~0.65, tune on real data) → suggest the name; the user confirms
  once and the voiceprint is updated as a running average. Unknown → "Speaker 2", rename in the UI,
  which saves a voiceprint.
- The "me" track is always the user; no voiceprint needed.
- Voiceprints are **biometric data** of colleagues (Illinois BIPA, GDPR art. 9 in the EU). Off-switch in
  settings, stored locally only, deletable per person; see §10.

---

## 8. Summaries, action items, side ideas — locally

Council's existing model calls (parking lot, Knowledge "ask") go through the Claude Code / Codex CLIs,
i.e. to Anthropic/OpenAI. Work meeting content must not take that path by default. So:

- **Local LLM**: llama.cpp (Vulkan backend, works on RDNA4) — either `llama-server` as a child process
  on 127.0.0.1 or the `llama-cpp-2` crate in-process. Candidates that fit 16 GB VRAM with a ~32k
  context: Qwen3-14B (Q4_K_M, ~9 GB, Apache-2.0) or gpt-oss-20b (~13 GB, Apache-2.0). Whisper is
  unloaded first; the two never share the GPU at once. Model fetched once on request, checksum-verified,
  like the Whisper model.
- **One structured pass** per meeting (map-reduce over chunks for long ones) producing JSON:
  `title`, `summary` (5–10 lines), `decisions[]`, `action_items[] {text, owner, due, mine}`,
  `open_questions[]`, `side_ideas[]` (tangents, "let's park that", ideas unrelated to the agenda).
  Reuse `parking.rs`'s "JSON even inside a code fence" parser.
- A per-meeting **"Send to Claude"** button may exist for non-sensitive meetings, off by default;
  open question whether to offer it at all.

---

## 9. How meetings appear in Council

Day-job meetings don't belong in Hearthwood. Projects already allow `repo_path` to be empty, so:

- **A "Day job" project** (no repo) is the default home for meetings; each meeting can be moved to
  another project.
- **Meetings view** (project → Meetings, plus a global list): date, title, duration, people, status
  (uploaded → transcribing → diarizing → summarizing → done). A meeting page shows:
  - summary, decisions, action items (checkboxes; "mine" filter), open questions;
  - the transcript with speaker colors, click a line to play from there (audio served from
    `data/meetings`), rename/merge speakers, fix text inline;
  - "Re-run summary", "Delete audio", "Delete meeting".
- **Knowledge**: a new automatic record in `knowledge.rs` (next to `decision_answered`,
  `work_finished`) — `meeting_recorded` writes one entry per meeting with summary, decisions and
  action items, so Knowledge search and the quick-answer box cover meetings. (Knowledge "ask" uses the
  CLI models → for the Day job project it must use the local LLM or be disabled; same concern as §8.)
- **Parking lot**: `side_ideas` go into the meeting's project's parking lot with a link back to the
  transcript line. An idea that is obviously about Hearthwood can be moved there with one click.
- **Remote**: the Meetings view works from the phone through Council Remote like other views
  (read + check off action items).
- **Search**: SQLite FTS5 over transcript segments.

### Data model (sketch)

```
meetings(id, project_id, title, started_at, duration_ms, source, audio_path, two_track,
         language, status, error, summary_json, created_at)
meeting_segments(id, meeting_id, start_ms, end_ms, track, speaker_id, text)
meeting_speakers(id, meeting_id, label, voice_id NULL)          -- "Speaker 2" or a known voice
meeting_voices(id, name, centroid BLOB, samples, updated_at)    -- voiceprints, deletable
meeting_actions(id, meeting_id, text, owner, due, mine, done)
remote_devices.scope  ('full' | 'upload_meeting')               -- new column
```

New module `src-tauri/src/meetings/` (ingest, transcribe, diarize, summarize, store), jobs queued one
at a time, progress as events (forwarded to Remote via `remote::publish`).

---

## 10. Legal and workplace

Not legal advice — check for the user's actual jurisdiction and employer.

- **Recording consent**: in the US, federal law and most states are one-party consent, but about a
  dozen are all-party (commonly listed: California, Connecticut (civil), Delaware, Florida, Illinois,
  Maryland, Massachusetts, Montana, Nevada, Pennsylvania, Washington). With participants in several
  states the strictest rule effectively applies. In the EU/UK, recording colleagues generally needs a
  legal basis and transparency under GDPR; Germany criminalises secretly recording non-public speech
  (StGB §201). **Practical rule: tell participants and get consent.** Meeting tools announce their own
  recording — this setup does not, so the user has to (e.g. a line in the invite or a word at the start).
- **Employer policy**: the user reports the employer allows recording. Worth having that in writing,
  including keeping transcripts on a personal computer.
- **Voiceprints** are biometric identifiers (BIPA in Illinois requires written consent; GDPR special
  category). Voice recognition should be opt-in and easy to wipe.
- **Design consequences**: disarmed by default; a visible indicator while recording; per-meeting delete
  that removes audio, transcript and derived Knowledge entries; audio retention limit; nothing leaves
  the machine (no cloud summaries by default).

---

## 11. Build plan

| Phase | What | Done when |
|---|---|---|
| **0. Feasibility** (30 min, a spare 3.5 mm cable) | On the work Mac: Audio MIDI Setup → + → Create Multi-Output Device; tick External Headphones (primary) and AirPods (drift correction). Does it need an admin password? Select it as speaker in the meeting app; check AirPods still work with their mic in a test call, and what the volume keys do. Cable the jack into the Linux laptop (any line/mic input) and record with `pw-record` / Audacity. | Clean "them" audio on the Linux laptop while you hear the call normally. If not → Option B (Pi gadget). |
| **1. Recorder** | `council-capture` daemon on the Linux laptop: PipeWire capture of line-in + mic into one stereo FLAC, VAD file splitting, arm/disarm + indicator, spool + upload with retries, user systemd unit, setup notes in `scripts/council-capture/`. | A one-hour test meeting produces one aligned stereo FLAC with no glitches or hum. |
| **2. Council ingest** | `meetings` tables + migration, `/api/upload/meeting`, upload-only device scope, inbox folder watcher, Meetings list with statuses, audio playback, arm/disarm from Council. | A file from the recorder shows up in Council within a minute of the meeting ending. |
| **3. Transcription** | `transcribe_long` with VAD chunking + timestamps, per-track transcription and merge, progress events, transcript view. Measure speed on the 9070 XT. | One-hour meeting transcribed in < 10 min; timestamps line up with playback. |
| **4. Diarization + voices** | sherpa-onnx crate, model download/checksum in Settings → Meetings, diarize "them" track, speaker rename/merge, voiceprints with confirm step. | Three-person test meeting labelled correctly; a returning colleague is recognised after being named once. |
| **5. Local summaries** | llama.cpp (Vulkan) runner + model download, structured summary pass, action items, Knowledge record, parking-lot side ideas, "Day job" project. | Summary/decisions/actions appear without any network call (verified with the network off). |
| **6. Polish** | FTS search, retention/cleanup, Remote (phone) view, glossary hints, per-meeting language, optional pyannote sidecar if accuracy needs it, optional live captions (recorder streams to Council during the meeting). | — |

Phases 2–5 are independent enough to split between workers once Phase 1's file format is fixed
(stereo FLAC + JSON sidecar).

---

## 12. Open questions for the user

Answered: work laptop is a Mac; employer allows recording; AirPods; Linux laptop and MacBook Neo
available as recorders.

1. **Where you work** — is the work Mac usually within cable reach of the Linux laptop (or the
   desktop running Council)? At the office too? (Office = spool and upload later; at the desk the
   desktop can record directly.)
2. **Which meeting apps** — Zoom, Teams, Meet, Slack huddles? (Each needs the Multi-Output Device picked
   as its speaker once.)
3. **AirPods model** — Pro 2 / 4 / Max? (Volume control without the volume keys differs.)
4. **Tailscale on the Linux laptop** — OK, or prefer a LAN-only upload listener?
5. **Summaries** — strictly local LLM always, or a per-meeting opt-in "send to Claude" for harmless
   meetings?
6. **Voice recognition of colleagues** — want it (opt-in voiceprints), or just "Speaker 1/2/3" each
   time?
7. **Where meetings live** — a separate "Day job" project (proposed), or somewhere else?
8. **Retention** — how long to keep audio (proposed 30 days) and transcripts (until deleted)?
9. **Typical meetings** — how many remote speakers usually, which language(s), and which states/countries
   are participants in (consent wording)?
10. **Live captions** during the meeting (Phase 6) — wanted, or after-the-fact only?

---

## Sources

- MacBook Neo specs (headphone jack, ports): <https://apple.com/macbook-neo/specs/>
- Multi-Output Device and drift correction: <https://support.apple.com/guide/audio-midi-setup/ams094c7edb4/mac>, AirPods + headphone jack: <https://eshop.macsales.com/blog/?p=45707>, <https://www.macrumors.com/how-to/output-mac-audio-two-pairs-headphones/>
- AirPlay devices drop out of Multi-Output Devices: <https://tidbits.com/2021/09/09/improve-your-macs-audio-by-combining-speakers/>
- Raspberry Pi USB gadget mode (USB-C port on Pi 4/5): <https://www.raspberrypi.com/news/usb-gadget-mode-in-raspberry-pi-os-ssh-over-usb/>
- Pi 5 gadget-mode guide: <https://www.hackster.io/news/ben-hardill-pens-a-new-guide-to-getting-a-raspberry-pi-5-talking-in-usb-gadget-mode-8c3427f49e6b>
- Pi Zero 2 W audio gadget: <https://hackster.io/masonrf/rpi-zero-2-w-audio-gadget-448a6a>
- Radxa Zero 3W ports: <https://docs.radxa.com/en/zero/zero3/hardware-design/hardware-interface>
- sherpa-onnx Rust crate: <https://docs.rs/sherpa-onnx>; sherpa-rs diarization: <https://docs.rs/sherpa-rs>
- pyannote segmentation-3.0: <https://huggingface.co/pyannote/segmentation-3.0>; community-1 (CC-BY-4.0, gated): <https://huggingface.co/pyannote/speaker-diarization-community-1>
- Recording-consent surveys: <https://justia.com/50-state-surveys/recording-phone-calls-and-conversations>, <https://ktslaw.com/en/blog/globalprivacy-and-cybersecuritylaw/2024/7/wiretap-laws-in-the-united-states>
