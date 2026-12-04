//! Opt-in native tests run in an isolated process beside the verified OBS runtime.
#[cfg(test)]
mod tests {
    use crate::engine::{AudioConfig, VideoConfig, ENGINE};
    #[test]
    #[ignore = "requires local OBS runtime and GPU; use scripts/capture-regression.ps1"]
    fn capture_matrix() {
        if std::env::var_os("CLIPFORGE_CAPTURE_MATRIX").is_none() {
            let me = std::env::current_exe().unwrap();
            let dir = me.parent().unwrap().parent().unwrap();
            let copy = dir.join(format!("capture-regression-{}.exe", std::process::id()));
            std::fs::copy(&me, &copy).unwrap();
            let result = crate::clips::hidden_cmd(&copy)
                .args([
                    "--ignored",
                    "--exact",
                    "capture_regression::tests::capture_matrix",
                    "--nocapture",
                ])
                .env("CLIPFORGE_CAPTURE_MATRIX", "1")
                .current_dir(dir)
                .output()
                .unwrap();
            let _ = std::fs::remove_file(copy);
            println!("{}", String::from_utf8_lossy(&result.stdout));
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        }
        let dir =
            std::env::temp_dir().join(format!("clipforge-capture-matrix-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = crate::clips::Settings {
            clips_dir: dir.to_string_lossy().to_string(),
            replay_seconds: 8.0,
            video_fps: 30,
            video_height: 720,
            ..Default::default()
        };
        let audio = AudioConfig::default();
        let video = VideoConfig {
            fps: 30,
            base: (1280, 720),
            out: (1280, 720),
        };
        struct Shutdown;
        impl Drop for Shutdown {
            fn drop(&mut self) {
                ENGINE.shutdown();
            }
        }
        let _shutdown = Shutdown;
        for (index, (name, width, height, restart)) in [
            ("window-fit", 640, 360, false),
            ("retarget", 1920, 1080, false),
            ("restart", 800, 600, true),
        ]
        .into_iter()
        .enumerate()
        {
            if restart {
                ENGINE.shutdown();
            }
            ENGINE.ensure_started(video, &audio).unwrap();
            let (output, _) = crate::setup::desired_config(&settings, &ENGINE.video_encoders());
            assert!(ENGINE.configure(output, video).unwrap());
            ENGINE
                .set_game(
                    Some(if index == 0 {
                        "clipforge-regression-a.exe"
                    } else {
                        "clipforge-regression-b.exe"
                    }),
                    false,
                )
                .unwrap();
            ENGINE.regression_pattern(width, height).unwrap();
            ENGINE.start_buffer().unwrap();
            // Rebinding default audio while recording exercises the device-rebuild path.
            let rebind = AudioConfig {
                voice_apps: vec!["clipforge-regression-voice.exe".into()],
                mic_device: "default".into(),
                output_device: "default".into(),
                ..audio.clone()
            };
            ENGINE.set_audio(&rebind).unwrap();
            ENGINE.set_audio(&audio).unwrap();
            let file = dir.join(format!("{name}.mp4"));
            ENGINE.start_session(&file).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(1500));
            ENGINE.regression_pattern(width + 1, height).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(1500));
            ENGINE.stop_session();
            assert_eq!(ENGINE.finished_sessions(), vec![file.clone()]);
            assert!(ENGINE.buffer_active());
            let duration = crate::clips::probe_clip_duration(&file.to_string_lossy()).unwrap();
            assert!((1.5..6.0).contains(&duration));
            let frame = crate::clips::ffmpeg_cmd(crate::clips::find_ffmpeg().unwrap())
                .args(["-v", "error", "-ss", "1", "-i"])
                .arg(&file)
                .args([
                    "-frames:v",
                    "1",
                    "-vf",
                    "scale=64:36",
                    "-pix_fmt",
                    "gray",
                    "-f",
                    "rawvideo",
                    "pipe:1",
                ])
                .output()
                .unwrap();
            assert!(frame.status.success());
            assert_eq!(frame.stdout.len(), 64 * 36);
            assert!(
                frame.stdout[18 * 64 + 32] > 25,
                "capture is black in {name}"
            );
            let later = crate::clips::ffmpeg_cmd(crate::clips::find_ffmpeg().unwrap())
                .args(["-v", "error", "-ss", "2.5", "-i"])
                .arg(&file)
                .args([
                    "-frames:v",
                    "1",
                    "-vf",
                    "scale=64:36",
                    "-pix_fmt",
                    "gray",
                    "-f",
                    "rawvideo",
                    "pipe:1",
                ])
                .output()
                .unwrap();
            assert!(later.status.success());
            assert_eq!(later.stdout.len(), 64 * 36);
            assert!(
                frame.stdout[18 * 64 + 32].abs_diff(later.stdout[18 * 64 + 32]) > 30,
                "frames did not update in {name}"
            );
            let replay = ENGINE.save().unwrap();
            assert!(crate::clips::probe_clip_duration(&replay.to_string_lossy()).unwrap() > 1.5);
            let roles = tauri::async_runtime::block_on(crate::clips::audio_track_roles(
                file.to_string_lossy().into(),
            ))
            .unwrap();
            assert!(roles.iter().any(|r| r == "mix"));
            ENGINE.stop_buffer().unwrap();
            println!("PASS {name}: {duration:.2}s, fitted {width}x{height}, audio rebind, session and replay");
        }
        println!("Artifacts: {}", dir.display());
    }
}
