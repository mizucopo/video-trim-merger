//! One local trace per export, including preparation and any retries. Never
//! include command arguments, error text, user paths or progress descriptions.
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;
use std::time::Instant;

tokio::task_local! {
    static LOG: File;
}

#[derive(Default)]
pub(crate) struct Log(Option<File>);

impl Log {
    pub(crate) fn new(directory: Option<&Path>) -> Self {
        fn open(directory: &Path) -> io::Result<File> {
            fs::create_dir_all(directory)?;
            // Replace only our last trace, without following an existing link.
            Ok(tempfile::NamedTempFile::new_in(directory)?
                .persist(directory.join("export-timing.log"))?)
        }
        Self(directory.and_then(|dir| open(dir).ok()))
    }

    pub(crate) fn record<T>(&self, work: impl FnOnce() -> T) -> T {
        match self.0.as_ref().and_then(|log| log.try_clone().ok()) {
            Some(file) => LOG.sync_scope(file, work),
            None => work(),
        }
    }
}

// The caller marks a completed stage explicitly. Early returns (including
// cancellation and failed GPU attempts) still leave their elapsed time.
#[must_use]
pub(crate) struct Timer {
    started: Instant,
    stage: &'static str,
    method: &'static str,
    audio: &'static str,
    decoder: &'static str,
    complete: bool,
}

impl Timer {
    pub(crate) fn new(stage: &'static str, method: &'static str) -> Self {
        Self {
            started: Instant::now(),
            stage,
            method,
            audio: "-",
            decoder: "-",
            complete: false,
        }
    }

    pub(super) fn audio(mut self, method: &'static str) -> Self {
        self.audio = method;
        self
    }

    pub(super) fn decoder(mut self, method: &'static str) -> Self {
        self.decoder = method;
        self
    }

    pub(crate) fn finish(mut self) {
        self.complete = true;
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        let elapsed = self.started.elapsed().as_micros();
        let _ = LOG.try_with(|mut log| {
            writeln!(
                log,
                "stage={} method={} audio={} elapsed_us={elapsed} decoder={} complete={}",
                self.stage, self.method, self.audio, self.decoder, self.complete,
            )
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_attempts_together_and_replaces_the_previous_export() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("export-timing.log");
        let log = Log::new(Some(root.path()));
        log.record(|| Timer::new("diagnosis", "ffprobe").decoder("cpu").finish());
        log.record(|| {
            drop(Timer::new("partial", "h264_videotoolbox"));
            Timer::new("partial", "libx264").audio("copy").finish();
        });
        let trace = fs::read_to_string(&path).unwrap();
        let lines: Vec<_> = trace.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("stage=diagnosis method=ffprobe audio=- elapsed_us="));
        assert!(lines[0].ends_with("decoder=cpu complete=true"));
        assert!(lines[1].ends_with("complete=false"));
        assert!(lines[2].ends_with("complete=true"));
        drop(log);
        let _next = Log::new(Some(root.path()));
        assert!(fs::read(&path).unwrap().is_empty());
        // Even a non-directory at the log location must not block the export.
        assert_eq!(Log::new(Some(&path)).record(|| 42), 42);
    }
}
