# ClipForge

Outplayed-style game clipping with OBS's capture engine built in — nothing else to install. Press a hotkey, keep the last 2–3 minutes of gameplay. No accounts, no cloud, no overlay injection.

![Tauri](https://img.shields.io/badge/Tauri_2-24C8DB?logo=tauri&logoColor=white)
![Rust](https://img.shields.io/badge/Rust-backend-orange?logo=rust)
![React](https://img.shields.io/badge/React-UI-61DAFB?logo=react&logoColor=black)

## Features

- **One-hotkey clipping** — `Alt+F10` saves the replay buffer (rebindable by pressing keys, no syntax). `Shift+Alt+F10` keeps only the last 30s.
- **Game-aware** — replay buffer arms itself when a game runs, disarms when it exits. Fullscreen games are detected automatically and remembered; zero idle GPU/RAM cost on the desktop.
- **Built-in capture engine** — OBS's engine (libobs) runs inside ClipForge: game-hook capture, hardware encoding and a RAM replay buffer, with no OBS install, no websocket and nothing extra in the tray. It downloads once on first run.
- **Configurable capture** — clip length, fps, resolution, bitrate and encoder (auto/AV1/HEVC/H264) all live in Settings and apply automatically.
- **Library** — thumbnail grid, per-game filter chips, search, favorites, black-clip scanner, storage cap (oldest non-favorites auto-recycled).
- **Editor** — waveform timeline with draggable trim handles, range preview/loop, frame-step keyboard shortcuts, lossless trim, inline rename.
- **Exports** — Discord-sized (10/50/500 MB, size-budgeted bitrate, auto-copied to clipboard), audio track picker (full mix / game only / mic only), GIF, frame PNG, multi-clip montage.
- **Hardware everything** — H264 encoder auto-detected per machine (NVENC → AMF → QuickSync → CPU). Recording uses the best codec your GPU offers (AV1 → HEVC → H264); if that encoder won't start, ClipForge falls back down the chain to CPU x264 and tells you, instead of recording nothing.
- **Auto-clip** — built in for CS2 and Dota 2 (Game State Integration), League (live client API), Rocket League (Stats API, enabled automatically), Arena Breakout: Infinite and Valheim (game logs), Valorant (detects the kill banner on screen, any weapon skin, no game access); anything else with custom log triggers. Kills close together become one clip covering 10s before the first kill through the last (max 2 min). Scripts and mods can request a clip with a Medal-compatible `POST http://127.0.0.1:3888/api/v1/event/invoke` (`{"eventName":"Ace","triggerActions":["SaveClip"]}`); requests from web pages are refused.
- **Full-session recording** (opt-in) — every game session is also saved as one video next to your clips, with each detected kill bookmarked on its timeline. It reuses the replay buffer's encoders (disk writes only, no extra encoding), records crash-safe, pauses when the drive runs low, and sessions count toward the storage cap.
- **Stuck-capture watch** — once a second ClipForge samples a 64×36 copy of what it's recording (on the GPU, no full-frame copies). If the picture stays black for 20s or frozen for 30s while you're playing, it re-attaches the capture; a black hook capture that persists switches that game to window capture, otherwise you get one notification.
- **Onboarding tutorial** — first launch walks through setup and how to use the app; replay it anytime from the Tutorial button in the sidebar.
- **Test my setup** — Settings → Health saves a sample from a running game and opens its last ~10 seconds in the editor. Confirm the picture and expected audio yourself; the original replay is preserved.
- **Safer keepers** — unreadable favorites stop automatic cleanup. Backup conflicts preserve the existing file and show an error; identical older backups are adopted after checking their contents.

Automatic cleanup also keeps the replay that just finished saving, even if that single clip exceeds the storage cap. It becomes eligible for cleanup on a later save unless starred.

## Install

1. Grab `clipforge_x64-setup.exe` from [Releases](../../releases) and run it (SmartScreen: *More info → Run anyway* — unsigned).
2. First launch downloads the capture engine once (~150 MB). The installer also fetches ffmpeg; if that's skipped (offline, etc.) the app offers a one-click install.
3. Play something. `Alt+F10`. Done.

## Development

```bash
npm install
npm run tauri dev     # full app (quit the installed tray instance first — hotkey clash)
npm run dev           # UI only in a browser, with mock data (src/tauri-shim.ts)
npm test              # frontend regression tests (Node 22.6+)
.\scripts\dev.ps1     # same as tauri dev, but kills the installed tray instance first
npm run tauri build -- --bundles nsis
.\scripts\install.ps1   # rebuild + silent local install + relaunch, no signing/GitHub
```

Stack: Tauri 2, React + TypeScript, Rust ([libobs-rs](https://github.com/libobs-rs/libobs-rs) for the embedded OBS engine, `sysinfo`, `notify`), ffmpeg for all media processing.

### Capture and library regression checks

Run `npm run benchmark:library` for measured grouping times at 1,000 and 10,000 clips. Browser preview `?preview=huge` supplies 10,000 fixture clips; choose **Name** sorting to exercise virtualization across the entire list.

Run `.\scripts\capture-regression.ps1` after launching a desktop development build once to install the OBS runtime. This opt-in matrix uses a separate process and temporary recordings. It verifies changing video frames, fitted source dimensions, capture retargeting, audio reconfiguration, engine restart, replay saving and playable sessions. It leaves the recordings in the printed temporary folder for inspection.

Real game hooks, secondary monitors, sleep/resume and physical audio-device changes require the actual games and hardware. In **Settings → Health → Test my setup**, choose each scenario, perform its instructions, save a sample, and confirm its picture and sound. **Recording history** lists the scenarios still awaiting verification and the last 200 capture events. An automated synthetic-source pass does not mark these hardware checks as verified.

Export jobs keep their input settings and destination when queued. Running jobs can be cancelled; failed, cancelled or interrupted jobs can be retried using the current destination. Restarted apps retain the queue history and mark unfinished work as interrupted. Clip exports preserve selected audio; montages use the first mixed track. Highlight decisions and export history stay local to the app.

## How it works

libobs does the heavy lifting in-process: game capture hook, hardware encoding, and a RAM replay buffer. ClipForge is the brain — a supervisor loop that starts the engine, aims capture at the detected game, arms the buffer only while a game is running, names clips after the detected game, and a library/editor UI on top of the resulting files.

## License

GPL-3.0-or-later (see [LICENSE](LICENSE)), as required by the embedded OBS engine.
