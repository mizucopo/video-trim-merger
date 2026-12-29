//! A one-way handoff from the copy attempt to partial planning. Never used
//! for decoded-frame diagnosis, staged parts, or the eventual output.
use super::*;
use media::{FileIdentity, tools::Tool};
use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::OsString;

type Tracks = Vec<Vec<Packet>>;

#[derive(PartialEq)]
struct ScanKey {
    source: FileIdentity,
    kept: Vec<Span>,
    indexes: Vec<Option<usize>>,
    streams: Vec<Value>,
    program: PathBuf,
    executable: FileIdentity,
    args: Vec<OsString>,
}

impl ScanKey {
    fn read(edit: &Edit, indexes: &[Option<usize>], command: &Command) -> Option<Self> {
        if !edit.video_damage.is_empty() {
            return None;
        }
        let program = executable_path(Path::new(command.get_program()))?;
        Some(Self {
            source: FileIdentity::read(&edit.clip.path).ok()?,
            kept: edit.kept.clone(),
            indexes: indexes.to_vec(),
            streams: edit.clip.probe.streams.clone(),
            executable: FileIdentity::read(&program).ok()?,
            program,
            // Includes input options, scope, stream selection and hash algorithm.
            args: command.get_args().map(OsString::from).collect(),
        })
    }
}

// Autodetection on Unix can leave a bare name for PATH lookup. Only reuse
// if all matching entries resolve to the same file (including symlinks).
fn executable_path(path: &Path) -> Option<PathBuf> {
    if path.is_absolute() {
        return path.canonicalize().ok();
    }
    if path.file_name()? != path.as_os_str() {
        return None;
    }
    let search = std::env::var_os("PATH")?;
    let mut candidates = std::env::split_paths(&search)
        .map(|dir| dir.join(path))
        .filter(|candidate| candidate.is_file());
    let first = candidates.next()?.canonicalize().ok()?;
    candidates
        .all(|p| p.canonicalize().ok().as_ref() == Some(&first))
        .then_some(first)
}

struct Saved {
    key: ScanKey,
    version: String,
    tracks: Tracks,
}

#[derive(Default)]
pub(crate) struct SourcePackets {
    saved: HashMap<usize, Saved>,
    retained: usize,
}

impl SourcePackets {
    // Copy can stop at the first unaligned cut. Avoid reading ahead into
    // another movie before we know it is needed.
    pub(super) fn for_copy(
        &mut self,
        edit: &Edit,
        operation: Option<&Operation>,
        on_time: impl FnMut(f64),
    ) -> Result<Cow<'_, [Vec<Packet>]>, RenderError> {
        check_cancelled(operation)?;
        let clip = &edit.clip;
        let indexes: Vec<_> = std::iter::once(Some(clip.video_index()))
            .chain(clip.audio_index().map(Some))
            .collect();
        let mut command = packet_command(&clip.path, &indexes, true)?;
        clip.verify()?;
        let before = ScanKey::read(edit, &indexes, &command);
        let timer = Timer::new("packet_scan", "sha256");
        let scan = scan_packets(&mut command, &indexes, operation, on_time)?;
        timer.finish();
        clip.verify()?;
        // Copy already holds the expected timeline. Bound additional packet
        // storage and let larger inputs follow the ordinary rescan path.
        const MAX_RETAINED: usize = 1_000_000;
        let count: usize = scan.tracks.iter().map(Vec::len).sum();
        if let (Some(key), Some(version)) = (before, scan.verified_version)
            && count <= MAX_RETAINED - self.retained
            && key.source == clip.identity
            && ScanKey::read(edit, &indexes, &command).as_ref() == Some(&key)
            && std::iter::once(clip.video())
                .chain(clip.audio())
                .zip(&scan.tracks)
                .all(|(stream, track)| number(stream, "nb_frames") == Some(track.len() as f64))
        {
            self.retained += count;
            let saved = self.saved.entry(clip.id).insert_entry(Saved {
                key,
                version,
                tracks: scan.tracks,
            });
            return Ok(Cow::Borrowed(&saved.into_mut().tracks));
        }
        Ok(Cow::Owned(scan.tracks))
    }

    pub(super) fn for_partial(
        mut self,
        plan: &Plan,
        operation: Option<&Operation>,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Vec<Tracks>, String> {
        check_cancelled(operation)?;
        let version = if self.saved.is_empty() {
            None
        } else {
            Tool::Ffprobe.version(operation).ok()
        };
        let parallel = std::thread::available_parallelism().is_ok_and(|n| n.get() >= 4);
        let edits: Vec<_> = plan.adopted_edits().collect();
        let mut output = Vec::with_capacity(edits.len());
        while let Some(&edit) = edits.get(output.len()) {
            check_cancelled(operation)?;
            let clip = &edit.clip;
            clip.verify()?;
            let first = Job::new(clip, output.len(), edits.len())?;
            if let Some(saved) = self.saved.remove(&clip.id)
                && Some(&saved.version) == version.as_ref()
                && ScanKey::read(edit, &first.indexes, &first.command).as_ref() == Some(&saved.key)
            {
                output.push(saved.tracks);
                continue;
            }
            if parallel
                && first.can_pair()
                && let Some(next) = edits.get(output.len() + 1)
                && !self.saved.contains_key(&next.clip.id)
                && !clip.identity.same_file(&next.clip.identity)
                && let Ok(second) = Job::new(&next.clip, output.len() + 1, edits.len())
                && second.can_pair()
            {
                next.clip.verify()?;
                let pair = Timer::new("packet_scan", "sha256_pair");
                let tracks = scan_pair(first, second, operation, progress)?;
                pair.finish();
                output.extend(tracks);
            } else {
                let timer = Timer::new("packet_scan", "sha256");
                output.push(first.with_progress(operation, progress)?);
                timer.finish();
            }
        }
        check_cancelled(operation)?;
        // Earlier sources may have changed while later ones were being read.
        plan.verify(|_, _| {})?;
        Ok(output)
    }
}

struct Job<'a> {
    clip: &'a Clip,
    indexes: Vec<Option<usize>>,
    command: Command,
    detail: String,
}

impl<'a> Job<'a> {
    fn new(clip: &'a Clip, index: usize, count: usize) -> Result<Self, String> {
        let indexes = partial::source_indexes(clip);
        // Resolve task-local tool paths on the calling thread.
        let command = packet_command(&clip.path, &indexes, true)?;
        Ok(Self {
            clip,
            indexes,
            command,
            detail: clip_detail(index, count, clip),
        })
    }

    fn can_pair(&self) -> bool {
        // Limit simultaneous reads to modest inputs with a known size.
        number(&self.clip.probe.format, "size")
            .is_some_and(|bytes| (1.0..=80. * 1024. * 1024.).contains(&bytes))
    }

    fn with_progress(
        mut self,
        operation: Option<&Operation>,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Tracks, String> {
        let times = timed_progress(
            progress,
            "映像と音声の時刻を読み取り中",
            &self.detail,
            self.clip.video_start(),
            self.clip.duration,
        );
        read_tracks(
            self.clip,
            &mut self.command,
            &self.indexes,
            operation,
            times,
        )
    }
}

fn read_tracks(
    clip: &Clip,
    command: &mut Command,
    indexes: &[Option<usize>],
    operation: Option<&Operation>,
    on_time: impl FnMut(f64),
) -> Result<Tracks, String> {
    let scan = scan_packets(command, indexes, operation, on_time);
    check_cancelled(operation)?;
    clip.verify()?;
    scan.map(|scan| scan.tracks)
        .map_err(|reason| format!("{} の時刻を確認できません。{}", clip.name, reason.message()))
}

// Keep progress and errors in input order. Each child has its own watcher,
// including when stdout is blocked. Cancel the second if the first fails.
fn scan_pair(
    first: Job<'_>,
    mut second: Job<'_>,
    operation: Option<&Operation>,
    progress: &mut dyn FnMut(Progress),
) -> Result<[Tracks; 2], String> {
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::time::Duration;
    let batch = Operation::default();
    std::thread::scope(|scope| {
        let (tx, rx) = mpsc::sync_channel(1);
        let start = second.clip.video_start();
        let duration = second.clip.duration;
        let detail = second.detail;
        let cancel = &batch;
        let worker = scope.spawn(move || {
            let mut clock = ProgressClock::default();
            read_tracks(
                second.clip,
                &mut second.command,
                &second.indexes,
                Some(cancel),
                |time| {
                    if clock.advance(time - start) {
                        let _ = tx.try_send(time);
                    }
                },
            )
        });
        let result = (|| {
            let tracks = first.with_progress(operation, progress)?;
            let mut report = timed_progress(
                progress,
                "映像と音声の時刻を読み取り中",
                &detail,
                start,
                duration,
            );
            loop {
                check_cancelled(operation)?;
                match rx.recv_timeout(Duration::from_millis(25)) {
                    Ok(time) => report(time),
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
            let next = worker
                .join()
                .map_err(|_| "時刻の検査結果を取得できませんでした。")??;
            Ok([tracks, next])
        })();
        if result.is_err() {
            batch.cancel();
        }
        result
    })
}

#[cfg(test)]
mod tests;
