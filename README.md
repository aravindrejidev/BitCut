# BitCut

A fast, minimalist, lossless video cutter for Android. It cuts clips out of big original movie files
(1080p / 4K, 10-bit HEVC, HDR, AC-3 / E-AC-3 / DTS / TrueHD ...) **without re-encoding**: packets are copied
byte-for-byte, so picture quality, colour depth and audio stay exactly as in the source.

- **~80 % Rust**: probing, keyframe search, MKV / MP4 cutting, storage checks, progress, errors, naming, time parsing.
- **~20 % Kotlin / Jetpack Compose**: file pickers (SAF), OLED black glass UI, and a thin JNI facade.
- Source files are never loaded: only headers are visited, only the bytes of the clip are read.

## Architecture

```
┌───────────────────────── Android (Kotlin, ~20 %) ─────────────────────────┐
│ MainActivity   SAF pickers (video, output folder), "Open with" intents    │
│ CutViewModel   UI state only – no media logic                             │
│ Ui.kt/Theme.kt Compose screen: OLED black + translucent "glass" panels    │
│ Native.kt      JNI facade, everything returns JSON / numbers              │
└───────────────┬────────────────────────────────────────────────────────────┘
                │ raw file descriptors (detachFd) + JSON strings
┌───────────────▼──────── rust/crates/bitcut-jni (cdylib) ──────────────────┐
│ handle table, cancel flag, throttled progress callback, free-space check, │
│ panic firewall. Owns the fds it is given.                                 │
└───────────────┬────────────────────────────────────────────────────────────┘
┌───────────────▼──────── rust/crates/bitcut-core (std only, 0 deps) ────────┐
│ session.rs  Session::open / keyframe / estimate_bytes / cut               │
│ mkv.rs      EBML index (clusters), keyframe search, streaming cutter      │
│ mp4.rs      moov sample tables, fast-start rewrite, co64 / 64-bit mdat    │
│ ebml.rs  reader.rs  time.rs  json.rs  media.rs  error.rs                  │
└────────────────────────────────────────────────────────────────────────────┘
```

### How a lossless cut works

1. **Open once** – `Session::open(fd)` detects MKV/WebM or MP4/MOV and builds a light index
   (MKV: cluster positions + timecodes; MP4: compact sample tables). Only headers are visited, so very large files index quickly.
2. **Snap to a keyframe** – video can only start on a keyframe. Modes: *Before* (nothing lost, a little lead-in),
   *Nearest*, *After* (no lead-in). The UI shows the exact start the clip will get.
3. **Clean tail** – the end is cut on a clean decode-order boundary, so B-frames never point at removed frames
   (a few frames more than you asked for, never a broken tail). Open-GOP leading pictures at the start are dropped.
4. **Copy** – MKV: blocks are copied verbatim into new clusters (only the 2-byte relative timecode changes), with
   fresh SeekHead / Info / Cues. MP4: sample tables are rebuilt, `moov` is written in front of `mdat`
   (fast-start) and sample bytes are copied untouched; an edit list keeps audio, video and subtitles in sync.
5. **Safe on Android** – SAF hands us file descriptors, never paths. Free space is checked before writing,
   cancel is honoured between blocks, and a failed or cancelled clip is truncated and deleted.

Verified against real x265 10-bit / x264 encodes (B-frames, open GOP, AC-3, AAC, SRT / mov_text): every copied
packet is byte-identical to the source and the clips decode cleanly in ffmpeg.

### JNI contract (`com.bitcut.app.Native`)

| call | returns |
|------|---------|
| `open(fd)` | `{"ok":true,"handle":1,"info":{container, duration_ms, tracks:[{label,...}]}}` |
| `keyframe(handle, ms, mode)` | ms or -1 (0 before · 1 nearest · 2 after · 3 previous · 4 next) |
| `cut(handle, outFd, startMs, endMs, snap, subs, listener)` | `{"ok":true,start_ms,end_ms,bytes}` or `{"ok":false,code,error}` |
| `cancel(handle)` / `close(handle)` | – |
| `parseTime(text)` / `formatTime(ms)` / `clipName(...)` | ms / text / file name |

## Build

You need: Rust (stable) with the Android targets, `cargo-ndk`, the Android SDK + NDK, JDK 17, Gradle 8.9.

```bash
rustup target add aarch64-linux-android armv7-linux-androideabi
cargo install cargo-ndk
export ANDROID_NDK_HOME=/path/to/ndk
gradle assembleRelease          # runs `cargo ndk` first, APK: app/build/outputs/apk/release/
```

Engine only (desktop, no Android needed):

```bash
cd rust
cargo test  -p bitcut-core --release                 # unit tests + ffmpeg round-trips (skipped if no ffmpeg)
cargo run   -p bitcut-core --release --example cut -- info movie.mkv
cargo run   -p bitcut-core --release --example cut -- cut movie.mkv clip.mkv 00:10:00 00:12:30 before
```

### Build from a phone only (GitHub Actions, free)

1. Create a new GitHub repository (private is fine).
2. *Add file → Upload files* → upload `BitCut.zip` as it is → *Commit*.
3. *Add file → Create new file* → name it `.github/workflows/build.yml` → paste the content of `bitcut-build.yml` → *Commit*.
   The workflow unpacks the zip by itself, builds the Rust engine and the APK (about 6–10 minutes).
4. *Actions* tab → open the finished run → *Artifacts* → **BitCut-apk** → download, unzip, install `app-release.apk`
   (allow "install unknown apps" for your browser / file manager).

## Limits (v0.1)

- MKV / WebM and MP4 / MOV (non-fragmented). Fragmented MP4 and live-style MKV with unknown-size clusters are rejected with a clear message.
- Lossless means keyframe-accurate: the start can only be a keyframe (x265 movies often have one every 4–10 s).
- MKV output keeps video, audio and (optionally) subtitles; chapters, tags and attachments are not copied.
- MP4 output keeps video, audio and text subtitles; timecode / data tracks are dropped.
- The output folder must be on storage that allows seeking (normal phone storage and SD cards do).
- Cutting runs while the screen is on; a very long queue should not be left in the background.

## Licence

MIT.

---

## ഫോണിൽ നിന്ന് മാത്രം ബിൽഡ് ചെയ്യാൻ (മലയാളം)

1. GitHub-ൽ പുതിയ repository ഉണ്ടാക്കുക.
2. **Add file → Upload files** വഴി `BitCut.zip` അതുപോലെ അപ്‌ലോഡ് ചെയ്ത് Commit ചെയ്യുക.
3. **Add file → Create new file** → പേര് `.github/workflows/build.yml` → `bitcut-build.yml` ഫയലിലെ ടെക്സ്റ്റ് പേസ്റ്റ് ചെയ്ത് Commit ചെയ്യുക. ബിൽഡ് തനിയെ തുടങ്ങും.
4. **Actions** ടാബിൽ ബിൽഡ് പൂർത്തിയായാൽ **BitCut-apk** ഡൗൺലോഡ് ചെയ്ത് zip തുറന്ന് `app-release.apk` ഇൻസ്റ്റാൾ ചെയ്യുക.
