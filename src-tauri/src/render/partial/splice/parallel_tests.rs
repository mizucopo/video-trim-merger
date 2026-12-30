//! Compare independent cuts without enabling concurrent encodes in the app.
use super::*;
use crate::render::encoder::HEVC_NVENC;
use std::time::Instant;

// Three non-key starts, each ending at the next closed GOP. The second cut
// is shorter than the first, and the third must wait for a free batch.
const CUTS: [Range<usize>; 3] = [3..24, 42..48, 56..72];
const X265: &str =
    "pools=1:frame-threads=1:log-level=error:repeat-headers=1:open-gop=0:bframes=0:scenecut=0";

#[derive(Clone, Copy, PartialEq)]
enum Trial {
    Serial,
    Pair,
    Cancel,
    MissingInput,
}

fn framehash(path: &Path) -> String {
    let mut cmd = output_command().unwrap();
    media::input_options(cmd.args(["-err_detect", "explode", "-ec", "0", "-threads", "1"]))
        .arg("-i")
        .arg(path)
        .args([
            "-fps_mode",
            "passthrough",
            "-enc_time_base",
            "demux",
            "-f",
            "framehash",
            "-hash",
            "sha256",
            "-",
        ]);
    String::from_utf8(media::run(&mut cmd).unwrap()).unwrap()
}

#[test]
#[ignore = "requires local FFmpeg with libx265, NVENC only when explicitly requested"]
fn independent_hevc_cuts_preserve_order_and_stop_on_cancel_or_error() {
    let root = tempfile::tempdir().unwrap();
    let input = root.path().join("source.mp4");
    media::run(
        output_command()
            .unwrap()
            .args([
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x192:rate=24:duration=3",
                "-c:v",
                "libx265",
                "-x265-params",
                X265,
                "-g",
                "24",
                "-color_range",
                "tv",
                "-colorspace",
                "bt709",
                "-color_primaries",
                "bt709",
                "-color_trc",
                "bt709",
            ])
            .arg(&input),
    )
    .unwrap();
    let target = &media::probe(&input).unwrap().streams[0];
    let video = if std::env::var("VIDEO_TRIM_TEST_REQUIRE_HEVC_NVENC").as_deref() == Ok("1") {
        Video::Gpu(HEVC_NVENC)
    } else {
        Video::Hevc
    };
    let run = |trial: Trial| {
        let folder = tempfile::tempdir_in(root.path()).unwrap();
        let limit = if trial == Trial::Serial { 1 } else { 2 };
        let batch = &Operation::default();
        let mut started = 0;
        let mut paths = Vec::new();
        let timer = Instant::now();
        let result = CUTS.chunks(limit).try_for_each(|cuts| {
            std::thread::scope(|scope| {
                let workers = cuts
                    .iter()
                    .map(|cut| {
                        started += 1;
                        let mut cmd = output_command().unwrap();
                        if trial == Trial::Cancel {
                            cmd.arg("-re");
                        }
                        media::input_options(&mut cmd)
                            .args([
                                "-threads",
                                "1",
                                "-ss",
                                &format!("{:.6}", cut.start as f64 / 24.),
                                "-i",
                            ])
                            .arg(if trial == Trial::MissingInput && started == 1 {
                                folder.path().join("missing.mp4")
                            } else {
                                input.clone()
                            })
                            .args(["-frames:v", &cut.len().to_string()]);
                        if matches!(video, Video::Gpu(_)) {
                            video.configure(&mut cmd, Some(target));
                        } else {
                            cmd.args(["-c:v", "libx265", "-crf", "18", "-x265-params", X265]);
                            configure_color(&mut cmd, target);
                        }
                        let path = folder.path().join(format!("{}.mp4", cut.start));
                        cmd.args(["-tag:v", "hev1"]).arg(&path);
                        let encoder = &video;
                        scope.spawn(move || {
                            run_with_progress(&mut cmd, Some(batch), Some(encoder), |_| {
                                if trial == Trial::Cancel {
                                    batch.cancel();
                                }
                            })
                            .map(|()| path)
                        })
                    })
                    .collect::<Vec<_>>();
                // Join in timeline order. On failure interrupt the other child
                // and let the scope reap it before removing its directory.
                for worker in workers {
                    match worker.join().unwrap() {
                        Ok(path) => paths.push(path),
                        Err(error) => {
                            batch.cancel();
                            return Err(error);
                        }
                    }
                }
                Ok(())
            })
        });
        if matches!(trial, Trial::Cancel | Trial::MissingInput) {
            assert_eq!(started, 2);
        }
        let hashes = result.map(|()| {
            eprintln!("{} x{limit}: {:?}", video.encoder_name(), timer.elapsed());
            paths
                .iter()
                .zip(CUTS)
                .map(|(path, cut)| {
                    let hash = framehash(path);
                    assert_eq!(
                        hash.lines().filter(|s| !s.starts_with('#')).count(),
                        cut.len()
                    );
                    hash
                })
                .collect::<Vec<_>>()
        });
        folder.close().unwrap();
        hashes
    };
    let serial = run(Trial::Serial).unwrap();
    assert_eq!(serial.len(), CUTS.len());
    assert_eq!(run(Trial::Pair).unwrap(), serial);
    assert_eq!(
        run(Trial::Cancel).unwrap_err().message(),
        crate::operation::CANCELLED
    );
    assert!(
        matches!(run(Trial::MissingInput), Err(RenderError::Stop(s)) if s.contains("missing.mp4"))
    );
}
