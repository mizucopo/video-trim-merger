use super::*;

#[test]
fn invalid_or_unlaunchable_paths_never_use_the_default() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("not executable.exe");
    let paths = ToolPaths {
        ffmpeg: path.to_str().unwrap().to_owned(),
        ffprobe: "ffprobe.exe".into(),
    };
    paths.clone().run(|| {
        assert!(ffmpeg().unwrap_err().contains("見つかりません"));
        assert!(ffprobe().unwrap_err().contains("絶対パス"));
    });
    fs::write(&path, b"").unwrap();
    paths.run(|| {
        assert_eq!(ffmpeg().unwrap().get_program(), path.as_os_str());
        assert!(
            Tool::Ffmpeg
                .version(None)
                .unwrap_err()
                .contains("起動できません")
        );
    });
}

#[test]
fn reports_working_encoders_alongside_individual_failures() {
    let mut warnings = Vec::new();
    let status = gpu_report(
        vec![
            ("h264_nvenc", Ok(())),
            ("h264_qsv", Err("No device".into())),
            ("h264_mf", Ok(())),
        ],
        &mut warnings,
    );
    assert!(status.available);
    assert_eq!(status.message, "NVENC、Media Foundation");
    assert_eq!(warnings, ["QSV は利用不可：No device"]);
}

#[cfg(unix)]
fn script(path: &Path, body: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    path.to_str().unwrap().to_owned()
}

#[cfg(unix)]
#[test]
fn detects_wrong_tool_and_mismatched_builds_even_when_version_exits_successfully() {
    let dir = tempfile::tempdir().unwrap();
    let paths = ToolPaths {
        ffmpeg: script(
            &dir.path().join("custom ffmpeg"),
            r#"if [ "$1" = -version ]; then echo 'ffmpeg version 9.1 Copyright'; exit; fi
echo 'GPU driver missing' >&2
exit 1"#,
        ),
        ffprobe: script(
            &dir.path().join("custom ffprobe"),
            "echo 'ffprobe version 8.1'",
        ),
    };
    paths.clone().run(|| {
        let status = Tool::Ffmpeg.check().unwrap();
        assert!(status.message.contains("FFmpeg 9.1"));
        assert!(!status.gpu.unwrap().available);
        let warning = status.warning.unwrap();
        assert!(warning.contains("ffprobe は 8.1"));
        assert!(warning.contains("GPU driver missing"));
        let probe = Tool::Ffprobe.check().unwrap();
        assert!(probe.message.contains("ffprobe 8.1"));
        assert!(probe.gpu.is_none());
        assert!(probe.warning.unwrap().contains("ffmpeg は 9.1"));
    });
    ToolPaths {
        ffprobe: paths.ffmpeg.clone(),
        ..paths
    }
    .run(|| {
        assert!(Tool::Ffprobe.version(None).unwrap_err().contains("ffprobe"));
        assert!(
            Tool::Ffmpeg
                .check()
                .unwrap()
                .warning
                .unwrap()
                .contains("組み合わせ")
        );
        assert!(check_tools().is_err());
    });
}

#[test]
#[ignore = "requires local FFmpeg and libx264"]
fn uses_explicit_tools_outside_path_for_loading_scanning_preview_and_verified_export() {
    use crate::{
        AppState, ExportMethod, ExportResult, GpuMode, Pending, Plan, destination::Destination,
    };

    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("Selected tools");
    fs::create_dir(&bin).unwrap();
    let select = |tool: Tool| {
        let name = tool.name();
        let default = autodetect(name).unwrap();
        let selected = bin.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        #[cfg(windows)]
        fs::copy(default, &selected).unwrap();
        #[cfg(unix)]
        {
            let original = if default.is_absolute() {
                default
            } else {
                std::env::split_paths(&std::env::var_os("PATH").unwrap())
                    .map(|path| path.join(name))
                    .find(|path| path.is_file())
                    .unwrap()
            };
            std::os::unix::fs::symlink(original, &selected).unwrap();
        }
        selected.to_str().unwrap().to_owned()
    };
    let tools = ToolPaths {
        ffmpeg: select(Tool::Ffmpeg),
        ffprobe: select(Tool::Ffprobe),
    };
    let root = dir.path().canonicalize().unwrap();
    let inputs = root.join("input");
    fs::create_dir(&inputs).unwrap();
    let mut state = AppState::default();
    tools.clone().run(|| {
        assert_eq!(ffmpeg().unwrap().get_program(), Path::new(&tools.ffmpeg));
        assert_eq!(ffprobe().unwrap().get_program(), Path::new(&tools.ffprobe));
        assert!(Tool::Ffprobe.check().unwrap().warning.is_none());
        let source = inputs.join("one.mp4");
        crate::media::tests::make_test_video(&source, "320x180");
        fs::copy(&source, inputs.join("two.mp4")).unwrap();
        let loaded = state.load_folder(inputs, None).unwrap();
        assert_eq!(loaded.clips.len(), 2);
        let clip = &loaded.clips[0];
        scan_caps(clip, None, |_| {}, &mut |_| {}).unwrap();
        thumbnail(clip, 0.1, &root.join("thumb.jpg")).unwrap();
        preview(clip, &root.join("preview.mp4")).unwrap();
        let edits = serde_json::from_value(serde_json::json!([
            {"id": 0, "exclusions": []}, {"id": 1, "exclusions": []}
        ]))
        .unwrap();
        let plan = Plan::for_export(&loaded.clips, edits, &loaded.warnings).unwrap();
        state.pending = Some((
            Pending {
                plan,
                destination: Destination::confirmed(&root.join("output.mp4"), None).unwrap(),
                render: ExportMethod::Copy,
                gpu_mode: GpuMode::Off,
                video: Video::Copy,
            },
            tools,
            Default::default(),
        ));
    });
    // A new setting must not change which tools render an already approved export.
    ToolPaths {
        ffmpeg: "bad".into(),
        ffprobe: "bad".into(),
    }
    .run(|| {
        let result = state
            .export_video(&Operation::default(), false, false, |_| {})
            .unwrap();
        assert!(matches!(result, ExportResult::Saved { .. }));
        assert!(ffmpeg().is_err() && ffprobe().is_err());
    });
    assert!(root.join("output.mp4").is_file());
}
