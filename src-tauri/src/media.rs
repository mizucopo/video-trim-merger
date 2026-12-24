use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, NaiveDate, NaiveDateTime};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::operation::{Operation, check_cancelled};

const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "mov", "m4v", "mkv", "webm", "avi", "mpeg", "mpg", "m2ts", "mts", "ts", "3gp", "3g2",
    "mxf", "flv", "wmv", "ogv", "dv",
];
const SAMPLE_RATE: usize = 8;
const SAMPLE_BYTES: usize = 64 * 36;
const SCAN_PROGRESS_INTERVAL: Duration = Duration::from_millis(125);
const PROCESS_CANCEL_INTERVAL: Duration = Duration::from_millis(25);
pub(crate) const STAGING_PREFIX: &str = ".video-trim-";

pub(crate) type FileKey = (u64, u128);

#[cfg(unix)]
pub(crate) fn directory_identity(path: &Path) -> Result<FileKey, String> {
    use std::os::unix::fs::MetadataExt;

    let metadata = fs::symlink_metadata(path).map_err(|error| error.to_string())?;
    if !metadata.is_dir() {
        return Err("フォルダを利用できません。".into());
    }
    Ok((metadata.dev(), metadata.ino().into()))
}

#[cfg(windows)]
pub(crate) fn directory_identity(path: &Path) -> Result<FileKey, String> {
    let (metadata, key, _) = windows_file_info(path).map_err(|error| error.to_string())?;
    if !metadata.is_dir() {
        return Err("フォルダを利用できません。".into());
    }
    Ok(key)
}

#[cfg(windows)]
fn windows_file_info(path: &Path) -> io::Result<(fs::Metadata, FileKey, i64)> {
    use std::mem::size_of;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_128, FILE_ID_INFO, FILE_READ_ATTRIBUTES,
        FileBasicInfo, FileIdInfo, GetFileInformationByHandleEx,
    };

    let handle = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = handle.metadata()?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other("リンク先のファイルは選べません。"));
    }
    let mut id = FILE_ID_INFO {
        VolumeSerialNumber: 0,
        FileId: FILE_ID_128 {
            Identifier: [0; 16],
        },
    };
    let mut basic = FILE_BASIC_INFO::default();
    // Query the ID and change time from the same handle as the metadata.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle.as_raw_handle(),
            FileIdInfo,
            (&raw mut id).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        ) != 0
            && GetFileInformationByHandleEx(
                handle.as_raw_handle(),
                FileBasicInfo,
                (&raw mut basic).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            ) != 0
    };
    if !ok {
        return Err(io::Error::last_os_error());
    }
    let key = (
        id.VolumeSerialNumber,
        u128::from_le_bytes(id.FileId.Identifier),
    );
    Ok((metadata, key, basic.ChangeTime))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileIdentity {
    key: FileKey,
    size: u64,
    modified: SystemTime,
    created: Option<SystemTime>,
    changed: (i64, i64),
}

impl FileIdentity {
    #[cfg(unix)]
    pub(crate) fn read(path: &Path) -> io::Result<Self> {
        Self::from_metadata(&fs::symlink_metadata(path)?)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn from_file(file: &File) -> io::Result<Self> {
        Self::from_metadata(&file.metadata()?)
    }

    #[cfg(unix)]
    fn from_metadata(metadata: &fs::Metadata) -> io::Result<Self> {
        use std::os::unix::fs::MetadataExt;

        if !metadata.is_file() {
            return Err(io::Error::other("通常のファイルを確認できません。"));
        }
        Ok(Self {
            key: (metadata.dev(), metadata.ino().into()),
            size: metadata.len(),
            modified: metadata.modified()?,
            created: metadata.created().ok(),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        })
    }

    #[cfg(windows)]
    pub(crate) fn read(path: &Path) -> io::Result<Self> {
        let (metadata, key, changed) = windows_file_info(path)?;
        if !metadata.is_file() {
            return Err(io::Error::other("通常のファイルを確認できません。"));
        }
        Ok(Self {
            key,
            size: metadata.len(),
            modified: metadata.modified()?,
            created: metadata.created().ok(),
            changed: (changed, 0),
        })
    }

    pub(crate) fn verify(&self, path: &Path) -> io::Result<()> {
        if Self::read(path)? != *self {
            return Err(io::Error::other("ファイルが変更または置換されています。"));
        }
        Ok(())
    }

    pub(crate) fn same_file(&self, other: &Self) -> bool {
        self.file_key() == other.file_key()
    }

    pub(crate) fn file_key(&self) -> FileKey {
        self.key
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    pub(crate) fn same_contents(&self, other: &Self) -> bool {
        self.same_file_and_data(other) && self.created == other.created
    }

    pub(crate) fn same_after_rename(&self, other: &Self) -> bool {
        // Renames can update ctime. Windows can also retain the old name's creation time.
        self.same_file_and_data(other) && (cfg!(windows) || self.created == other.created)
    }

    fn same_file_and_data(&self, other: &Self) -> bool {
        self.same_file(other) && self.size == other.size && self.modified == other.modified
    }
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Probe {
    pub(crate) streams: Vec<Value>,
    pub(crate) format: Value,
    #[serde(skip)]
    pub(crate) has_spatial_boxes: bool,
    #[serde(skip)]
    has_hdr_boxes: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Clip {
    pub(crate) id: usize,
    #[serde(skip)]
    pub(crate) path: PathBuf,
    pub(crate) name: String,
    pub(crate) relative_path: String,
    pub(crate) duration: f64,
    pub(crate) preview_offset: f64,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) capture_day: Option<String>,
    pub(crate) captured_at: Option<String>,
    #[serde(skip)]
    pub(crate) identity: FileIdentity,
    #[serde(skip)]
    pub(crate) folder_identity: FileKey,
    #[serde(skip)]
    pub(crate) probe: Probe,
    #[serde(skip)]
    video_position: usize,
    #[serde(skip)]
    audio_position: Option<usize>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
pub(crate) struct Span {
    pub(crate) start: f64,
    pub(crate) end: f64,
}

impl Span {
    pub(crate) fn length(self) -> f64 {
        self.end - self.start
    }
}

impl Clip {
    pub(crate) fn video(&self) -> &Value {
        &self.probe.streams[self.video_position]
    }

    pub(crate) fn audio(&self) -> Option<&Value> {
        self.audio_position
            .map(|position| &self.probe.streams[position])
    }

    pub(crate) fn video_index(&self) -> usize {
        stream_index(self.video()).expect("validated video stream index")
    }

    pub(crate) fn audio_index(&self) -> Option<usize> {
        self.audio().and_then(stream_index)
    }

    pub(crate) fn video_start(&self) -> f64 {
        number(self.video(), "start_time")
            .or_else(|| number(&self.probe.format, "start_time"))
            .unwrap_or(0.0)
    }

    pub(crate) fn video_extradata(&self, operation: Option<&Operation>) -> Result<Vec<u8>, String> {
        let index = self.video_index().to_string();
        run_with_operation(
            input_options(ffmpeg()?.args([
                "-v",
                "error",
                "-nostdin",
                &format!("-dump_attachment:{index}"),
                "pipe:1",
            ]))
            .arg("-i")
            .arg(&self.path)
            .args([
                "-map",
                &format!("0:{index}"),
                "-frames:v",
                "0",
                "-c",
                "copy",
                "-f",
                "null",
                "-",
            ]),
            operation,
        )
    }

    pub(crate) fn verify(&self) -> Result<(), String> {
        self.identity
            .verify(&self.path)
            .map_err(|error| format!("{}: {error}", self.relative_path))
    }

    pub(crate) fn protected_features(&self) -> Vec<&'static str> {
        self.probe.protected_features(self.video())
    }
}

impl Probe {
    pub(crate) fn is_mp4_family(&self) -> bool {
        self.format["format_name"]
            .as_str()
            .is_some_and(|names| names.split(',').any(|name| name == "mov"))
    }

    pub(crate) fn protected_features(&self, video: &Value) -> Vec<&'static str> {
        let sides = video["side_data_list"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|side| side["side_data_type"].as_str())
            .map(str::to_ascii_lowercase)
            .collect::<Vec<_>>();
        let mut features = Vec::new();
        if self.has_hdr_boxes
            || matches!(
                video["color_transfer"].as_str(),
                Some("smpte2084" | "arib-std-b67")
            )
            || matches!(
                video["codec_tag_string"].as_str(),
                Some("dvh1" | "dvhe" | "dva1" | "dvav")
            )
            || sides.iter().any(|side| {
                [
                    "mastering display",
                    "content light",
                    "hdr",
                    "dovi",
                    "dolby vision",
                ]
                .iter()
                .any(|tag| side.contains(tag))
            })
        {
            features.push("HDR");
        }
        if self.has_spatial_boxes
            || sides
                .iter()
                .any(|side| side.contains("spherical") || side.contains("stereo 3d"))
            || [&self.format["tags"], &video["tags"]]
                .into_iter()
                .any(spatial_tags)
        {
            features.push("360度・立体映像");
        }
        features
    }
}

fn spatial_tags(tags: &Value) -> bool {
    tags.as_object().is_some_and(|tags| {
        tags.iter().any(|(key, value)| {
            let key = key.to_ascii_lowercase();
            let value = value.as_str().unwrap_or_default().to_ascii_lowercase();
            key.contains("spherical")
                || key.contains("projection")
                    && (value.contains("equirectangular") || value.contains("cubemap"))
                || key.contains("model")
                    && [
                        "insta360 one x",
                        "insta360 x2",
                        "insta360 x3",
                        "insta360 x4",
                        "insta360 x5",
                        "insta360 pro",
                        "insta360 titan",
                        "gopro max",
                        "ricoh theta",
                        "gear 360",
                        "virb 360",
                        "osmo 360",
                    ]
                    .iter()
                    .any(|model| value.contains(model))
        })
    })
}

pub(crate) fn number(section: &Value, key: &str) -> Option<f64> {
    let value = &section[key];
    value
        .as_f64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|value| value.is_finite())
}

fn stream_index(stream: &Value) -> Option<usize> {
    usize::try_from(stream["index"].as_u64()?).ok()
}

fn best_stream(streams: &[Value], kind: &str) -> Option<usize> {
    streams
        .iter()
        .enumerate()
        .filter_map(|(position, stream)| {
            let index = stream_index(stream)?;
            (stream["codec_type"] == kind && stream["disposition"]["attached_pic"] != 1).then_some(
                (
                    position,
                    stream["disposition"]["default"].as_u64().unwrap_or(0),
                    index,
                ),
            )
        })
        .max_by_key(|&(_, default, index)| (default, Reverse(index)))
        .map(|(position, _, _)| position)
}

fn executable(name: &str) -> Result<Command, String> {
    #[cfg(unix)]
    let executable = ["/opt/homebrew/bin", "/usr/local/bin"]
        .into_iter()
        .map(|directory| Path::new(directory).join(name))
        .find(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from(name));
    // Native PR tests must use the verified tools even on hosts with Homebrew.
    #[cfg(all(test, unix))]
    let executable = std::env::var_os("VIDEO_TRIM_TEST_FFMPEG_DIR")
        .map(|directory| PathBuf::from(directory).join(name))
        .unwrap_or(executable);
    #[cfg(windows)]
    let executable = {
        let filename = format!("{name}.exe");
        std::env::var_os("PATH")
            .as_deref()
            .into_iter()
            .flat_map(std::env::split_paths)
            .filter(|directory| directory.is_absolute())
            .map(|directory| directory.join(&filename))
            .find(|path| path.is_file())
            .ok_or_else(|| tool_error(name, &io::Error::from(io::ErrorKind::NotFound)))?
    };
    let mut command = Command::new(executable);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.stdin(Stdio::null());
    Ok(command)
}

pub(crate) fn ffmpeg() -> Result<Command, String> {
    executable("ffmpeg")
}

pub(crate) fn ffprobe() -> Result<Command, String> {
    executable("ffprobe")
}

pub(crate) fn check_tools() -> Result<(), String> {
    check_tools_with_operation(None)
}

pub(crate) fn check_tools_with_operation(operation: Option<&Operation>) -> Result<(), String> {
    check_cancelled(operation)?;
    for mut command in [ffprobe()?, ffmpeg()?] {
        run_tool_check(command.arg("-version"), operation)?;
    }
    Ok(())
}

pub(crate) fn input_options(command: &mut Command) -> &mut Command {
    // Treat all inputs as self-contained local media, even when the file suffix is misleading.
    command.args([
        "-protocol_whitelist",
        "file",
        "-format_whitelist",
        "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,avi,mpeg,mpegts,mpegtsraw,mpegvideo,mxf,flv,ogg,asf,asf_o,dv",
    ])
}

pub(crate) fn tool_error(tool: &str, error: &io::Error) -> String {
    let setup = if cfg!(target_os = "macos") {
        "Homebrew で brew install ffmpeg を実行してください。"
    } else {
        "FFmpeg と ffprobe をインストールし、PATH に追加してください。"
    };
    format!("{tool} を起動できません。{setup}({error})")
}

pub(crate) fn command_error(tool: &str, output: &[u8]) -> String {
    let output = String::from_utf8_lossy(output);
    let details = output.trim().lines().take(8).collect::<Vec<_>>().join("\n");
    if details.is_empty() {
        format!("{tool} の処理に失敗しました。")
    } else {
        format!("{tool} の処理に失敗しました。\n{details}")
    }
}

pub(crate) fn run(command: &mut Command) -> Result<Vec<u8>, String> {
    let result = command.output();
    let tool = command_name(command);
    let output = result.map_err(|error| tool_error(tool, &error))?;
    if !output.status.success() {
        return Err(command_error(tool, &output.stderr));
    }
    Ok(output.stdout)
}

fn command_name(command: &Command) -> &str {
    Path::new(command.get_program())
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("FFmpeg")
}

pub(crate) fn run_with_operation(
    command: &mut Command,
    operation: Option<&Operation>,
) -> Result<Vec<u8>, String> {
    if operation.is_none() {
        return run(command);
    }
    run_streaming(command, operation, read_bytes)
}

fn read_bytes(mut stream: impl Read) -> io::Result<Vec<u8>> {
    let mut output = Vec::new();
    stream.read_to_end(&mut output)?;
    Ok(output)
}

pub(crate) fn run_streaming<T>(
    command: &mut Command,
    operation: Option<&Operation>,
    read: impl FnOnce(BufReader<ChildStdout>) -> io::Result<T>,
) -> Result<T, String> {
    read_process(command, operation, None, read, command_error)
}

// Only bound version checks and short synthetic probes, never a user export.
pub(crate) fn run_tool_check(
    command: &mut Command,
    operation: Option<&Operation>,
) -> Result<(), String> {
    read_process(
        command,
        operation,
        Some(Duration::from_secs(10)),
        read_bytes,
        command_error,
    )
    .map(|_| ())
}

pub(crate) fn read_process<T, E: From<String>>(
    command: &mut Command,
    operation: Option<&Operation>,
    timeout: Option<Duration>,
    read: impl FnOnce(BufReader<ChildStdout>) -> io::Result<T>,
    failed: impl FnOnce(&str, &[u8]) -> E,
) -> Result<T, E> {
    read_with_diagnostics(command, operation, timeout, read, failed).map(|(data, _)| data)
}

pub(crate) fn read_with_diagnostics<T, E: From<String>>(
    command: &mut Command,
    operation: Option<&Operation>,
    timeout: Option<Duration>,
    read: impl FnOnce(BufReader<ChildStdout>) -> io::Result<T>,
    failed: impl FnOnce(&str, &[u8]) -> E,
) -> Result<(T, Vec<u8>), E> {
    check_cancelled(operation)?;
    let child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let tool = command_name(command);
    let mut child = child.map_err(|error| tool_error(tool, &error))?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");

    let result: Result<_, String> = thread::scope(|scope| {
        let stderr = scope.spawn(|| read_bytes(stderr));
        let (read_done, read_status) = mpsc::channel();
        // Cancellation must reach the child even while the caller is blocked on stdout.
        let watcher = scope.spawn(move || wait_for_child(child, operation, read_status, timeout));
        let data = read(BufReader::new(stdout));
        let _ = read_done.send(data.is_err());
        let status = watcher
            .join()
            .map_err(|_| "処理結果を取得できませんでした。")?
            .map_err(|error| error.to_string())?;
        let stderr = stderr
            .join()
            .map_err(|_| "処理結果を取得できませんでした。")?
            .map_err(|error| error.to_string())?;
        Ok((status, stderr, data))
    });
    check_cancelled(operation)?;
    let (status, stderr, data) = result?;
    if !status.success() {
        return Err(failed(tool, &stderr));
    }
    Ok((data.map_err(|error| error.to_string())?, stderr))
}

fn wait_for_child(
    mut child: Child,
    operation: Option<&Operation>,
    read_status: Receiver<bool>,
    timeout: Option<Duration>,
) -> io::Result<ExitStatus> {
    let started = Instant::now();
    let mut reading = true;
    loop {
        if operation.is_some_and(Operation::is_cancelled) {
            break;
        }
        if timeout.is_some_and(|limit| started.elapsed() >= limit) {
            let _ = child.kill();
            child.wait()?;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "FFmpeg の動作確認がタイムアウトしました。",
            ));
        }
        if reading {
            match read_status.recv_timeout(PROCESS_CANCEL_INTERVAL) {
                Ok(false) => reading = false,
                Ok(true) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
        } else if operation.is_none() && timeout.is_none() {
            return child.wait();
        } else {
            thread::sleep(PROCESS_CANCEL_INTERVAL);
        }
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {}
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        }
    }
    let _ = child.kill();
    child.wait()
}

#[cfg(test)]
pub(crate) fn probe(path: &Path) -> Result<Probe, String> {
    probe_with_operation(path, None)
}

pub(crate) fn probe_with_operation(
    path: &Path,
    operation: Option<&Operation>,
) -> Result<Probe, String> {
    check_cancelled(operation)?;
    let output = run_with_operation(
        input_options(ffprobe()?.args(["-v", "error"]))
            .args([
                "-show_format",
                "-show_streams",
                "-show_data_hash",
                "sha256",
                "-of",
                "json",
                "-i",
            ])
            .arg(path),
        operation,
    )?;
    let mut result: Probe = serde_json::from_slice(&output).map_err(|error| error.to_string())?;
    if result.is_mp4_family() {
        let flags = container_metadata(path)
            .map_err(|error| format!("コンテナの付加情報を確認できません。({error})"))?;
        result.has_spatial_boxes = flags.spatial;
        result.has_hdr_boxes = flags.hdr;
    }
    check_cancelled(operation)?;
    Ok(result)
}

#[derive(Default)]
struct BoxFlags {
    media_data: Vec<std::ops::Range<u64>>,
    spatial: bool,
    hdr: bool,
}

fn container_metadata(path: &Path) -> io::Result<BoxFlags> {
    // MP4 can contain projection/HDR boxes which aren't exposed by every ffprobe version.
    // Scan metadata boxes only; jumping over mdat also keeps this cheap on large inputs.
    let mut file = BufReader::new(File::open(path)?);
    let end = file.get_ref().metadata()?.len();
    let mut offset = 0;
    let mut flags = BoxFlags::default();
    while end - offset >= 8 {
        file.seek(SeekFrom::Start(offset))?;
        let mut header = [0; 8];
        file.read_exact(&mut header)?;
        let (size, header_size) =
            match u32::from_be_bytes(header[..4].try_into().expect("four bytes")) {
                0 => (end - offset, 8),
                1 => {
                    let mut extended = [0; 8];
                    file.read_exact(&mut extended)?;
                    (u64::from_be_bytes(extended), 16)
                }
                size => (u64::from(size), 8),
            };
        if size < header_size || size > end - offset {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "不正な MP4 ボックスです。",
            ));
        }
        if &header[4..] == b"mdat" {
            flags.media_data.push(offset + header_size..offset + size);
        }
        if matches!(&header[4..], b"moov" | b"uuid" | b"meta") {
            scan_box_flags((&mut file).take(size - header_size), &mut flags)?;
        }
        offset += size;
    }
    Ok(flags)
}

fn scan_box_flags(mut data: impl Read, flags: &mut BoxFlags) -> io::Result<()> {
    const SPHERICAL_UUID: [u8; 16] = [
        0xff, 0xcc, 0x82, 0x63, 0xf8, 0x55, 0x4a, 0x93, 0x88, 0x14, 0x58, 0x7a, 0x02, 0x52, 0x1f,
        0xdd,
    ];
    const SPHERICAL_NAMESPACE: &[u8] = b"/videos/1.0/spherical/";
    let mut bytes = [0; 16 * 1024];
    let mut tail = 0;
    while !(flags.spatial && flags.hdr) {
        let read = data.read(&mut bytes[tail..])?;
        if read == 0 {
            break;
        }
        let length = tail + read;
        let chunk = &bytes[..length];
        flags.spatial |= chunk.windows(16).any(|value| value == SPHERICAL_UUID)
            || chunk.windows(11).any(|value| value == b"GSpherical:")
            || chunk
                .windows(SPHERICAL_NAMESPACE.len())
                .any(|value| value == SPHERICAL_NAMESPACE)
            || chunk
                .windows(8)
                .any(|value| atom_marker(value, &[b"sv3d", b"st3d", b"vexu", b"lhvC", b"SA3D"]));
        flags.hdr |= chunk
            .windows(8)
            .any(|value| atom_marker(value, &[b"dvcC", b"dvvC", b"dvwC", b"mdcv", b"clli"]));
        tail = length.min(SPHERICAL_NAMESPACE.len() - 1);
        bytes.copy_within(length - tail..length, 0);
    }
    Ok(())
}

fn atom_marker(header: &[u8], tags: &[&[u8; 4]]) -> bool {
    let size = u32::from_be_bytes(header[..4].try_into().expect("four bytes"));
    size >= 8 && tags.iter().any(|tag| header[4..] == tag[..])
}

struct Capture {
    day: NaiveDate,
    text: String,
    order: NaiveDateTime,
}

fn capture_value(text: &str) -> Option<Capture> {
    let text = text.trim();
    let (day, text, order) = if let Ok(date) = DateTime::parse_from_rfc3339(text)
        .or_else(|_| DateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f%z"))
    {
        (date.date_naive(), date.to_rfc3339(), date.naive_utc())
    } else if let Ok(date) = NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f")
        .or_else(|_| NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f"))
        .or_else(|_| NaiveDateTime::parse_from_str(text, "%Y:%m:%d %H:%M:%S%.f"))
    {
        (
            date.date(),
            date.format("%Y-%m-%dT%H:%M:%S%.f").to_string(),
            date,
        )
    } else {
        let date = NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()?;
        (date, date.to_string(), date.and_hms_opt(0, 0, 0)?)
    };
    // Several camera/container formats use these epoch dates for an unset field.
    if matches!(day.to_string().as_str(), "1904-01-01" | "1970-01-01") {
        return None;
    }
    Some(Capture { day, text, order })
}

fn capture_date(probe: &Probe, video: &Value) -> Option<Capture> {
    let tags = [&probe.format["tags"], &video["tags"]];
    // A camera-local capture date retains the actual day even if remuxing also supplied a UTC tag.
    [
        "com.apple.quicktime.creationdate",
        "date_recorded",
        "date_original",
        "datetimeoriginal",
        "creation_time",
    ]
    .into_iter()
    .find_map(|key| {
        tags.iter().find_map(|section| {
            section.as_object()?.iter().find_map(|(name, value)| {
                name.eq_ignore_ascii_case(key)
                    .then(|| capture_value(value.as_str()?))
                    .flatten()
            })
        })
    })
}

fn clip(root: &Path, path: PathBuf, id: usize) -> Result<(Clip, Option<NaiveDateTime>), String> {
    clip_with_operation(root, path, id, None)
}

fn clip_with_operation(
    root: &Path,
    path: PathBuf,
    id: usize,
    operation: Option<&Operation>,
) -> Result<(Clip, Option<NaiveDateTime>), String> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("ファイル名を表示できません。")?
        .to_owned();
    let relative = path
        .strip_prefix(root)
        .ok()
        .and_then(Path::to_str)
        .ok_or("ファイルの場所を表示できません。")?;
    #[cfg(windows)]
    let relative_path = relative.replace('\\', "/");
    #[cfg(not(windows))]
    let relative_path = relative.to_owned();
    let identity = FileIdentity::read(&path).map_err(|error| error.to_string())?;
    let folder_identity = directory_identity(path.parent().ok_or("フォルダがありません。")?)?;
    let probe = probe_with_operation(&path, operation)?;
    let video_position =
        best_stream(&probe.streams, "video").ok_or("映像トラックがありません。")?;
    let audio_position = best_stream(&probe.streams, "audio");
    let video = &probe.streams[video_position];
    let container_start = number(&probe.format, "start_time").unwrap_or(0.0);
    let video_offset = number(video, "start_time").unwrap_or(container_start) - container_start;
    let duration = [
        number(video, "duration"),
        number(&probe.format, "duration").map(|duration| duration - video_offset),
    ]
    .into_iter()
    .flatten()
    .find(|&value| value > 0.0 && Duration::try_from_secs_f64(value).is_ok())
    .ok_or("映像の長さを取得できません。")?;
    let dimension = |field| {
        video[field]
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .unwrap_or(0)
    };
    let capture = capture_date(&probe, video);
    identity.verify(&path).map_err(|error| error.to_string())?;
    let clip = Clip {
        id,
        path,
        name,
        relative_path,
        duration,
        preview_offset: video_offset.max(0.0),
        width: dimension("width"),
        height: dimension("height"),
        capture_day: capture.as_ref().map(|capture| capture.day.to_string()),
        captured_at: capture.as_ref().map(|capture| capture.text.clone()),
        identity,
        folder_identity,
        probe,
        video_position,
        audio_position,
    };
    Ok((clip, capture.map(|capture| capture.order)))
}

fn video_candidate(path: &Path) -> bool {
    !path
        .file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with("._"))
        && path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                VIDEO_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str())
            })
}

#[derive(Serialize)]
pub(crate) struct DroppedClips {
    pub(crate) clips: Vec<Clip>,
    failures: Vec<DropFailure>,
}

#[derive(Serialize)]
struct DropFailure {
    name: String,
    reason: String,
}

fn dropped_clip(
    path: &Path,
    root: Option<&Path>,
    id: usize,
    seen: &HashSet<FileKey>,
    allowed: &impl Fn(&Path) -> bool,
) -> Result<Option<Clip>, String> {
    if !path.is_absolute() || !allowed(path) {
        return Err("ファイルへのアクセスが許可されていません。".into());
    }
    if path.is_dir() {
        return Err("フォルダは追加できません。動画ファイルを選んでください。".into());
    }
    if !video_candidate(path) {
        return Err("非対応のファイル形式です。".into());
    }
    // Inspect the original entry before canonicalizing to reject links.
    let identity =
        FileIdentity::read(path).map_err(|error| format!("ファイルを読み込めません。{error}"))?;
    if seen.contains(&identity.file_key()) {
        return Ok(None);
    }
    let path = path
        .canonicalize()
        .map_err(|error| format!("ファイルの場所を確認できません。{error}"))?;
    let parent = path.parent().ok_or("元動画のフォルダがありません。")?;
    let in_root = root.filter(|root| path.starts_with(root));
    let (mut video, _) = clip(in_root.unwrap_or(parent), path.clone(), id)
        .map_err(|error| format!("動画を読み込めません。{error}"))?;
    if video.identity != identity {
        return Err("読み込み中にファイルが変更されました。".into());
    }
    // The display label is also written to the MP4 edit record. Keep it relative.
    if in_root.is_none() {
        let folder = parent
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("ルート");
        let prefix = if root.is_some() {
            "別フォルダ/"
        } else {
            ""
        };
        video.relative_path = format!("{prefix}{folder}/{}", video.name);
    }
    Ok(Some(video))
}

pub(crate) fn dropped_clips(
    root: Option<&Path>,
    existing: &[Clip],
    first_id: usize,
    paths: impl IntoIterator<Item = PathBuf>,
    allowed: impl Fn(&Path) -> bool,
) -> DroppedClips {
    let mut seen: HashSet<_> = existing
        .iter()
        .map(|clip| clip.identity.file_key())
        .collect();
    let mut labels: HashSet<_> = existing
        .iter()
        .map(|clip| clip.relative_path.clone())
        .collect();
    let mut clips = Vec::new();
    let mut failures = Vec::new();
    for path in paths {
        let mut video = match dropped_clip(&path, root, first_id + clips.len(), &seen, &allowed) {
            Ok(Some(video)) => video,
            Ok(None) => continue,
            Err(reason) => {
                let name = path
                    .file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
                    .into_owned();
                failures.push(DropFailure { name, reason });
                continue;
            }
        };
        unique_label(&mut video, &mut labels);
        seen.insert(video.identity.file_key());
        clips.push(video);
    }
    DroppedClips { clips, failures }
}

fn unique_label(video: &mut Clip, labels: &mut HashSet<String>) {
    let label = video.relative_path.clone();
    let mut number = 2;
    while !labels.insert(video.relative_path.clone()) {
        video.relative_path = format!("{label} ({number})");
        number += 1;
    }
}

#[cfg(test)]
pub(crate) fn discover(root: &Path) -> Result<(Vec<Clip>, Vec<String>), String> {
    discover_folder(root, None)
}

pub(crate) fn discover_folder(
    root: &Path,
    refresh: Option<&Operation>,
) -> Result<(Vec<Clip>, Vec<String>), String> {
    let (mut clips, warnings) = read_folder(root, refresh, None)?;
    // Manual refresh replaces the entire library, including any drops.
    // Do not reset edits when every candidate failed to load.
    if refresh.is_some() && clips.is_empty() && !warnings.is_empty() {
        return Err(warnings.join("\n"));
    }
    for (id, clip) in clips.iter_mut().enumerate() {
        clip.id = id;
    }
    Ok((clips, warnings))
}

fn search_subfolder(path: &Path, after_export: bool) -> bool {
    if after_export && cfg!(target_os = "macos") && refresh::system_trash(path) {
        return false;
    }
    !path
        .file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with(STAGING_PREFIX))
}

fn read_folder(
    root: &Path,
    refresh: Option<&Operation>,
    previous: Option<&HashMap<&Path, &Clip>>,
) -> Result<(Vec<Clip>, Vec<String>), String> {
    let mut folders = vec![root.to_path_buf()];
    let mut warnings = Vec::new();
    let mut clips = Vec::new();
    while let Some(folder) = folders.pop() {
        check_cancelled(refresh)?;
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) if folder == root || refresh.is_some() => return Err(error.to_string()),
            Err(error) => {
                warnings.push(format!(
                    "{}: {error}",
                    folder.strip_prefix(root).unwrap_or(&folder).display()
                ));
                continue;
            }
        };
        for entry in entries {
            check_cancelled(refresh)?;
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) if refresh.is_some() => return Err(error.to_string()),
                Err(error) => {
                    warnings.push(error.to_string());
                    continue;
                }
            };
            let path = entry.path();
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                // An unreadable entry could be a whole subtree.
                Err(error) if refresh.is_some() => return Err(error.to_string()),
                Err(error) => {
                    warnings.push(format!(
                        "{}: {error}",
                        path.strip_prefix(root).unwrap_or(&path).display()
                    ));
                    continue;
                }
            };
            if kind.is_dir() && search_subfolder(&path, previous.is_some()) {
                folders.push(path);
            } else if kind.is_file() && video_candidate(&path) {
                let old = previous
                    .and_then(|clips| clips.get(path.as_path()))
                    .copied();
                match refresh::read_video(root, &path, old, refresh) {
                    Ok(video) => clips.push(video),
                    Err(error) => {
                        check_cancelled(refresh)?;
                        let relative = path.strip_prefix(root).unwrap_or(&path);
                        warnings.push(format!("{}: {error}", relative.display()));
                        // A failed probe cannot confirm deletion. Retain the old
                        // identity so preview and export still verify the original.
                        if let Some(clip) = old {
                            clips.push(refresh::cached_video(clip));
                        }
                    }
                }
            }
        }
    }
    clips.sort_by(|(left, left_time), (right, right_time)| {
        (left_time.is_none(), left_time, &left.relative_path).cmp(&(
            right_time.is_none(),
            right_time,
            &right.relative_path,
        ))
    });
    let clips = clips.into_iter().map(|(clip, _)| clip).collect();
    warnings.sort();
    Ok((clips, warnings))
}

mod refresh;
pub(crate) use refresh::refresh_clips;

#[cfg(test)]
mod refresh_tests;

#[derive(Clone, Copy)]
struct Luma {
    mean: f64,
    upper: u8,
    peak: u8,
    range: u8,
}

impl Luma {
    fn sample(pixels: &[u8; SAMPLE_BYTES]) -> Self {
        let mut histogram = [0; 256];
        let mut sum = 0;
        let mut peak = 0;
        for &pixel in pixels {
            histogram[usize::from(pixel)] += 1;
            sum += u32::from(pixel);
            peak = peak.max(pixel);
        }
        let quantile = |count| {
            let mut cumulative = 0;
            for (value, frequency) in (0..=u8::MAX).zip(histogram) {
                cumulative += frequency;
                if cumulative >= count {
                    return value;
                }
            }
            u8::MAX
        };
        let upper = quantile(SAMPLE_BYTES * 98 / 100);
        Self {
            mean: f64::from(sum) / SAMPLE_BYTES as f64,
            upper,
            peak,
            range: upper - quantile(SAMPLE_BYTES * 2 / 100),
        }
    }

    fn uniform_dark(self) -> bool {
        self.upper <= 30 && self.peak <= 42 && self.range <= 10
    }

    fn abrupt_to(self, outside: Self) -> bool {
        outside.upper.saturating_sub(self.upper) >= 20
            && (outside.mean - self.mean >= 15.0 || outside.range >= 24)
    }
}

fn abrupt_boundary(inside: Luma, outside: Luma, next: Option<Luma>) -> bool {
    inside.abrupt_to(outside)
        && !next.is_some_and(|next| {
            let mean_change = outside.mean - inside.mean;
            let upper_change = outside.upper.saturating_sub(inside.upper);
            next.mean - outside.mean >= (mean_change * 0.4).max(4.0)
                && f64::from(next.upper.saturating_sub(outside.upper))
                    >= (f64::from(upper_change) * 0.4).max(5.0)
        })
}

fn cap_ranges(frames: &[Luma], duration: f64) -> Vec<Span> {
    cap_ranges_at(frames, duration, |index| index as f64 / SAMPLE_RATE as f64)
}

fn cap_ranges_at(frames: &[Luma], end_time: f64, time: impl Fn(usize) -> f64) -> Vec<Span> {
    let mut candidates = Vec::new();
    let mut index = 0;
    while index < frames.len() {
        if !frames[index].uniform_dark() {
            index += 1;
            continue;
        }

        let start = index;
        let mut low = frames[index].mean;
        let mut high = low;
        while index < frames.len() && frames[index].uniform_dark() {
            low = low.min(frames[index].mean);
            high = high.max(frames[index].mean);
            index += 1;
        }
        let end = index;
        if high - low > 4.0 || (start == 0 && end == frames.len()) {
            continue;
        }

        // At least one boundary must be visible. Any internal boundary must be a cut,
        // so a slow fade into/out of a dark shot doesn't qualify as a cap candidate.
        if (start > 0
            && !abrupt_boundary(
                frames[start],
                frames[start - 1],
                start
                    .checked_sub(2)
                    .and_then(|index| frames.get(index))
                    .copied(),
            ))
            || (end < frames.len()
                && !abrupt_boundary(frames[end - 1], frames[end], frames.get(end + 1).copied()))
        {
            continue;
        }

        let span = Span {
            start: time(start),
            end: if end == frames.len() {
                end_time
            } else {
                time(end).min(end_time)
            },
        };
        if span.length() >= 1.0 {
            candidates.push(span);
        }
    }
    candidates
}

mod scan;
pub(crate) use scan::scan_caps;

#[cfg(test)]
mod scan_tests;

pub(crate) fn thumbnail(clip: &Clip, time: f64, destination: &Path) -> Result<(), String> {
    if !time.is_finite() || time < 0.0 || time >= clip.duration {
        return Err("サムネイルの位置が動画の範囲を超えています。".into());
    }
    clip.verify()?;
    let seek = (time + clip.video_start()
        - number(&clip.probe.format, "start_time").unwrap_or(0.0))
    .max(0.0);
    run(
        input_options(ffmpeg()?.args(["-v", "error", "-nostdin", "-xerror", "-n"]))
            .args(["-ss", &format!("{seek:.6}"), "-i"])
            .arg(&clip.path)
            .args([
                "-map",
                &format!("0:{}", clip.video_index()),
                "-vf",
                "scale=w='min(iw,320)':h='min(ih,180)':force_original_aspect_ratio=decrease",
                "-frames:v",
                "1",
                "-f",
                "image2",
                "-update",
                "1",
            ])
            .arg(destination),
    )?;
    clip.verify()?;
    if !destination.is_file() {
        return Err("この位置の映像フレームを取得できませんでした。".into());
    }
    Ok(())
}

pub(crate) fn preview(clip: &Clip, destination: &Path) -> Result<(), String> {
    clip.verify()?;
    let mut command = ffmpeg()?;
    input_options(command.args(["-v", "error", "-nostdin", "-xerror", "-n"]))
        .arg("-i")
        .arg(&clip.path)
        .args(["-map", &format!("0:{}", clip.video_index())]);
    if let Some(index) = clip.audio_index() {
        command.args(["-map", &format!("0:{index}")]);
    }
    run(command.args([
        "-vf",
        "scale=w='min(iw,960)':h='min(ih,540)':force_original_aspect_ratio=decrease:force_divisible_by=2,format=yuv420p",
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-c:a",
        "aac",
        "-ac",
        "2",
        "-map_metadata",
        "-1",
        "-movflags",
        "+faststart",
        "-f",
        "mp4",
    ]).arg(destination))?;
    clip.verify()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operation::{CANCELLED, CancelStatus};
    use serde_json::json;
    use std::io::{BufRead, Write};

    #[test]
    fn cancels_and_reaps_a_child_with_stalled_output() {
        const FIXTURE: &str = "VIDEO_TRIM_MERGER_STALLED_PROCESS_TEST";
        if std::env::var_os(FIXTURE).is_some() {
            println!("{FIXTURE}");
            io::stdout().flush().unwrap();
            thread::sleep(Duration::from_secs(10));
            return;
        }

        let operation = Operation::default();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "media::tests::cancels_and_reaps_a_child_with_stalled_output",
                "--nocapture",
            ])
            .env(FIXTURE, "1");
        let mut cancelled_at = None;
        let result = run_streaming(&mut command, Some(&operation), |stdout| {
            for line in stdout.lines() {
                if line?.contains(FIXTURE) {
                    cancelled_at = Some(Instant::now());
                    assert_eq!(operation.cancel(), CancelStatus::Cancelling);
                }
            }
            Ok(())
        });
        assert_eq!(result.unwrap_err(), CANCELLED);
        assert!(cancelled_at.unwrap().elapsed() < Duration::from_secs(5));

        let started = Instant::now();
        let timeout = read_process(
            &mut command,
            None,
            Some(Duration::from_millis(100)),
            read_bytes,
            command_error,
        );
        assert!(timeout.unwrap_err().contains("タイムアウト"));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn capture_metadata_keeps_the_camera_local_day() {
        let probe: Probe = serde_json::from_value(json!({
            "format": {"tags": {
                "creation_time": "2026-11-18T15:10:00Z",
                "com.apple.quicktime.creationdate": "2026-11-19T00:10:00+0900"
            }},
            "streams": [{"tags":{"creation_time":"2026-11-18T15:10:00Z"}}]
        }))
        .unwrap();
        let capture = capture_date(&probe, &probe.streams[0]).unwrap();
        assert_eq!(capture.day.to_string(), "2026-11-19");
        assert_eq!(capture.order.to_string(), "2026-11-18 15:10:00");
        assert_eq!(capture.text, "2026-11-19T00:10:00+09:00");
    }

    #[test]
    fn exif_capture_metadata_takes_precedence_over_container_creation() {
        let probe: Probe = serde_json::from_value(json!({
            "format": {"tags": {"creation_time": "2026-11-30T12:00:00Z"}},
            "streams": [{"tags": {"DateTimeOriginal": "2026:11:19 21:43:00"}}]
        }))
        .unwrap();
        let capture = capture_date(&probe, &probe.streams[0]).unwrap();
        assert_eq!(capture.day.to_string(), "2026-11-19");
        assert_eq!(capture.text, "2026-11-19T21:43:00");
    }

    #[test]
    fn missing_or_placeholder_capture_metadata_remains_unknown() {
        let probe: Probe = serde_json::from_value(json!({
            "format": {"tags": {"creation_time": "1904-01-01T00:00:00Z"}},
            "streams": [{"tags":{"creation_time":"1970-01-01T00:00:00Z"}}]
        }))
        .unwrap();
        assert!(capture_date(&probe, &probe.streams[0]).is_none());
    }

    fn gray(level: u8) -> Luma {
        Luma::sample(&[level; SAMPLE_BYTES])
    }

    #[test]
    fn detects_stable_dark_intervals_between_cuts_and_at_both_ends() {
        let dark = gray(4);
        let bright = gray(95);
        let mut frames = Vec::new();
        for color in [dark, bright, dark, bright, dark] {
            frames.extend([color; SAMPLE_RATE]);
        }
        assert_eq!(
            cap_ranges(&frames, 5.0),
            [
                Span {
                    start: 0.0,
                    end: 1.0
                },
                Span {
                    start: 2.0,
                    end: 3.0
                },
                Span {
                    start: 4.0,
                    end: 5.0
                },
            ]
        );
        assert!(cap_ranges(&[dark; 10], 2.5).is_empty());
    }

    #[test]
    fn rejects_night_detail_and_gradual_fades_even_near_black() {
        let mut lamps = [2; SAMPLE_BYTES];
        lamps[54] = 100;
        lamps[800] = 60;
        let night = Luma::sample(&lamps);
        let mut frames = vec![gray(90); SAMPLE_RATE];
        frames.extend([night; SAMPLE_RATE * 2]);
        frames.extend([gray(90); SAMPLE_RATE]);
        assert!(cap_ranges(&frames, 4.0).is_empty());

        let mut fade = vec![gray(92), gray(69), gray(46), gray(23)];
        fade.extend([gray(1); 8]);
        fade.extend([gray(23), gray(46), gray(69), gray(92)]);
        assert!(cap_ranges(&fade, 4.0).is_empty());
    }

    #[test]
    fn drop_failures_identify_each_unsupported_unreadable_or_unauthorized_entry() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let folder = base.join("directory.mp4");
        fs::create_dir(&folder).unwrap();
        let unsupported = base.join("notes.txt");
        fs::write(&unsupported, "text").unwrap();
        let denied = base.join("denied.mp4");
        let paths = [
            folder,
            unsupported,
            base.join("missing.mp4"),
            denied.clone(),
            PathBuf::from("relative.mp4"),
        ];
        let result = dropped_clips(None, &[], 0, paths, |path| path != denied);
        assert!(result.clips.is_empty());
        let failures: Vec<_> = result
            .failures
            .iter()
            .map(|failure| failure.name.as_str())
            .collect();
        assert_eq!(
            failures,
            [
                "directory.mp4",
                "notes.txt",
                "missing.mp4",
                "denied.mp4",
                "relative.mp4"
            ]
        );
        assert!(result.failures[0].reason.contains("フォルダ"));
        assert!(result.failures[1].reason.contains("形式"));
        assert!(result.failures[2].reason.contains("読み込めません"));
        assert!(
            result.failures[3..]
                .iter()
                .all(|failure| failure.reason.contains("許可"))
        );
    }

    pub(super) fn make_test_video(path: &Path, size: &str) {
        run(ffmpeg()
            .unwrap()
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                &format!("color=size={size}:duration=1"),
                "-c:v",
                "libx264",
            ])
            .arg(path))
        .unwrap();
    }

    #[test]
    fn refresh_can_be_cancelled_while_a_preview_holds_the_library() {
        let state = std::sync::Mutex::new(crate::AppState::default());
        let preview = state.lock().unwrap();
        let operation = Operation::default();
        thread::scope(|scope| {
            let (send, receive) = std::sync::mpsc::channel();
            let pending = &operation;
            let library = &state;
            scope.spawn(move || {
                send.send(
                    crate::refresh_library(library, pending, crate::AppState::refresh_folder).err(),
                )
                .unwrap();
            });
            assert_eq!(operation.cancel(), CancelStatus::Cancelling);
            let result = receive.recv_timeout(Duration::from_secs(3));
            drop(preview);
            assert_eq!(result.unwrap().as_deref(), Some(CANCELLED));
        });
    }

    #[test]
    fn refresh_folder_requires_a_selected_directory_and_preserves_state_on_failure() {
        let mut state = crate::AppState::default();
        assert!(state.refresh_folder(&Operation::default()).is_err());
        let source = crate::Source::new(None, vec![], vec!["original".into()]).unwrap();
        let cache = source.cache.path().to_owned();
        state.source = Some(source);
        assert!(state.refresh_folder(&Operation::default()).is_err());

        let dir = tempfile::tempdir().unwrap();
        state.source.as_mut().unwrap().root = Some(dir.path().canonicalize().unwrap());
        let operation = Operation::default();
        operation.cancel();
        assert!(matches!(state.refresh_folder(&operation), Err(error) if error == CANCELLED));
        dir.close().unwrap();
        assert!(state.refresh_folder(&Operation::default()).is_err());
        let source = state.source.unwrap();
        assert_eq!(source.warnings, ["original"]);
        assert_eq!(source.cache.path(), cache);
    }

    #[test]
    #[ignore = "requires local FFmpeg and its H.264 encoder"]
    fn refresh_folder_reprobes_changes_and_replaces_the_cache_only_on_success() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let root = base.join("library");
        fs::create_dir(&root).unwrap();
        let changed = root.join("a.mp4");
        let removed = root.join("b.mp4");
        make_test_video(&changed, "160x90");
        fs::copy(&changed, &removed).unwrap();
        let mut state = crate::AppState::default();
        let initial = state.load_folder(root.clone(), None).unwrap();
        assert_eq!(initial.clips.len(), 2);
        assert_eq!(initial.clips[0].width, 160);
        let source = state.source.as_mut().unwrap();
        let cache = source.cache.path().to_owned();
        source.thumbnails.insert((0, 0), cache.join("old.jpg"));
        source.previews.insert(0, cache.join("old.mp4"));

        let nested = root.join("camera");
        fs::create_dir(&nested).unwrap();
        let added = nested.join("output.mp4");
        fs::rename(removed, &added).unwrap();
        let original = fs::read(&added).unwrap();
        let outside = base.join("outside.mp4");
        fs::rename(&changed, &outside).unwrap();
        state.add_dropped(vec![outside.clone()], |_| true).unwrap();
        make_test_video(&changed, "320x180");
        let replacement = fs::read(&changed).unwrap();

        let operation = Operation::default();
        let updated = state.refresh_folder(&operation).unwrap();
        assert_eq!(operation.cancel(), CancelStatus::Finished);
        assert!(updated.warnings.is_empty());
        assert_eq!(updated.root, root);
        assert_eq!(updated.clips.len(), 2);
        assert_eq!(updated.clips[0].relative_path, "a.mp4");
        assert_eq!(updated.clips[0].width, 320);
        assert_eq!(updated.clips[1].relative_path, "camera/output.mp4");
        let source = state.source.as_ref().unwrap();
        assert_eq!(source.next_id, 2);
        assert_ne!(source.cache.path(), cache);
        assert!(source.thumbnails.is_empty() && source.previews.is_empty());
        assert_eq!(fs::read(&changed).unwrap(), replacement);
        assert_eq!(fs::read(&added).unwrap(), original);
        assert_eq!(fs::read(outside).unwrap(), original);

        fs::remove_file(changed).unwrap();
        fs::remove_file(added).unwrap();
        let broken = root.join("broken.mp4");
        fs::write(&broken, b"not a video").unwrap();
        assert!(state.refresh_folder(&Operation::default()).is_err());
        assert_eq!(state.source.as_ref().unwrap().clips.len(), 2);
        fs::remove_file(broken).unwrap();
        let empty = state.refresh_folder(&Operation::default()).unwrap();
        assert!(empty.clips.is_empty() && empty.warnings.is_empty());
        assert_eq!(state.source.unwrap().root, Some(root));
    }

    #[test]
    #[ignore = "requires local FFmpeg and its H.264 encoder"]
    fn drops_without_a_folder_use_the_first_adopted_video_for_export() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let other = base.join("camera");
        fs::create_dir(&other).unwrap();
        let first = base.join("clip.mp4");
        let second = other.join("clip.mp4");
        make_test_video(&first, "160x90");
        fs::copy(&first, &second).unwrap();
        let mut state = crate::AppState::default();
        let rejected = state.add_dropped(vec![other.clone()], |_| true).unwrap();
        assert_eq!(rejected.failures.len(), 1);
        assert!(state.source.is_none());
        let result = state
            .add_dropped(
                vec![first.clone(), base.join("missing.mp4"), second.clone()],
                |_| true,
            )
            .unwrap();
        assert_eq!(result.failures.len(), 1);
        assert_eq!(result.failures[0].name, "missing.mp4");
        assert_eq!(result.clips.len(), 2);
        assert_eq!(result.clips[1].relative_path, "camera/clip.mp4");
        let duplicate = state.add_dropped(vec![first, second], |_| true).unwrap();
        assert!(duplicate.clips.is_empty() && duplicate.failures.is_empty());
        let source = state.source.unwrap();
        let proxy = source.cache.path().join("preview.mp4");
        preview(source.clip(0).unwrap(), &proxy).unwrap();
        assert!(proxy.is_file());
        let edits = serde_json::from_value(json!([
            { "id": 1, "exclusions": [{ "start": 0.0, "end": 0.2, "kind": "manual" }] },
            { "id": 0, "exclusions": [] }
        ]))
        .unwrap();
        let plan = crate::Plan::for_export(&source.clips, edits, &source.warnings).unwrap();
        assert_eq!(source.export_directory(&plan).unwrap(), other);
        assert!((plan.duration - 1.8).abs() < 0.001);
        assert!(source.warnings.is_empty());

        // The cut is between keyframes, so exercise the approved re-encode path.
        let method = crate::ExportMethod::full(
            &plan,
            "正確な切断".into(),
            &Operation::default(),
            &mut |_| {},
        )
        .unwrap();
        let stage = tempfile::tempdir_in(&other).unwrap();
        let rendered = method
            .render(
                &plan,
                stage.path(),
                &crate::Video::Cpu,
                &Operation::default(),
                |_| {},
            )
            .unwrap();
        let output = probe(&rendered.path).unwrap();
        let record = crate::destination::edit_record(&output.format).unwrap();
        assert_eq!(record["adopted"][0]["source"], "camera/clip.mp4");
        assert_eq!(
            record["adopted"][1]["source"],
            source.clips[0].relative_path
        );
    }

    #[test]
    #[ignore = "requires local FFmpeg and its H.264 encoder"]
    fn drops_only_new_videos_and_distinguishes_identical_names() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let root = base.join("library");
        let first = base.join("one").join("camera");
        let second = base.join("two").join("camera");
        let folder = base.join("folder.mp4");
        for directory in [&root, &first, &second, &folder] {
            fs::create_dir_all(directory).unwrap();
        }
        let original = root.join("clip.MP4");
        make_test_video(&original, "160x90");
        let a = first.join("clip.MP4");
        let b = second.join("clip.MP4");
        let unsupported = first.join("clip.txt");
        for copy in [&a, &b, &unsupported, &folder.join("nested.mp4")] {
            fs::copy(&original, copy).unwrap();
        }
        let alias = first.join("alias.mp4");
        fs::hard_link(&original, &alias).unwrap();
        let broken = first.join("broken.mp4");
        fs::write(&broken, b"not a video").unwrap();
        let (existing, _) = discover(&root).unwrap();
        assert_eq!(existing.len(), 1);
        let paths = [
            original,
            alias,
            a.clone(),
            unsupported,
            folder,
            broken,
            a.clone(),
            b.clone(),
        ];
        let result = dropped_clips(Some(&root), &existing, 4, paths, |_| true);
        assert_eq!(result.failures.len(), 3);
        assert_eq!(result.failures[2].name, "broken.mp4");
        assert!(result.failures[2].reason.contains("読み込めません"));
        let added = result.clips;
        assert_eq!(added.len(), 2);
        assert_eq!((added[0].id, added[1].id), (4, 5));
        assert_eq!(added[0].path, a);
        assert_eq!(added[1].path, b);
        assert_ne!(added[0].relative_path, added[1].relative_path);
        for video in &added {
            assert!(
                video
                    .relative_path
                    .starts_with("別フォルダ/camera/clip.MP4")
            );
            video.verify().unwrap();
        }
        let duplicate = dropped_clips(Some(&root), &added, 6, [a, b], |_| true);
        assert!(duplicate.clips.is_empty() && duplicate.failures.is_empty());
    }

    #[test]
    #[ignore = "requires local FFmpeg and its H.264 encoder"]
    fn scan_reports_playback_time_for_long_and_short_clips() {
        let directory = tempfile::tempdir().unwrap();
        for duration in [600, 5] {
            let path = directory.path().join(format!("{duration}s.mp4"));
            run(ffmpeg()
                .unwrap()
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("color=white:size=640x360:rate=30:duration={duration}"),
                    "-vf",
                    "drawbox=color=black:t=fill:enable='lt(t,2)'",
                    "-c:v",
                    "libx264",
                    "-preset",
                    "ultrafast",
                ])
                .arg(&path))
            .unwrap();
            let (clip, _) = clip(directory.path(), path, 0).unwrap();
            let operation = Operation::default();
            let cancelled = scan_caps(
                &clip,
                Some(&operation),
                |_| {
                    operation.cancel();
                },
                &mut |_| {},
            );
            assert_eq!(cancelled.unwrap_err(), CANCELLED);

            let mut progress = Vec::new();
            let scan = scan_caps(
                &clip,
                Some(&Operation::default()),
                |seconds| {
                    progress.push(seconds);
                },
                &mut |_| panic!("healthy scan must not enter recovery"),
            )
            .unwrap();

            assert!(scan.unscanned.is_empty());
            assert_eq!(
                scan.ranges,
                [Span {
                    start: 0.0,
                    end: 2.0
                }]
            );
            assert_eq!(progress.first(), Some(&(1.0 / SAMPLE_RATE as f64)));
            assert_eq!(progress.last(), Some(&f64::from(duration)));
            assert!(progress.windows(2).all(|pair| pair[0] < pair[1]));
        }
    }

    #[test]
    fn finds_spatial_markers_across_metadata_read_boundaries() {
        let mut bytes = vec![0; 16 * 1024 - 5];
        bytes.extend_from_slice(b"/videos/1.0/spherical/");
        bytes.extend_from_slice(b"\0\0\0\x18dvcC");
        let mut flags = BoxFlags::default();
        scan_box_flags(bytes.as_slice(), &mut flags).unwrap();
        assert!(flags.spatial && flags.hdr);
    }
}
