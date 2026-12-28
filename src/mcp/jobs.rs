use std::{
    collections::VecDeque,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use tempfile::TempPath;

use super::{files::Files, tool};
use crate::{formats, model::Project, video_export};

pub fn tools() -> Vec<Value> {
    let path = json!({"type":"string","description":"Absolute local output path. Published only on success."});
    let overwrite = json!({"type":"boolean","default":false});
    let track = json!({"type":"integer","minimum":0,"description":"Audio stream index from list_tracks. Defaults to selected."});
    let mut movie = json!({
        "width":{"type":"integer","minimum":2,"maximum":7680,"multipleOf":2},
        "height":{"type":"integer","minimum":2,"maximum":4320,"multipleOf":2},
        "fps":{"type":"integer","minimum":1,"maximum":120},
        "quality":{"type":"integer","minimum":1,"maximum":20,"default":4,"description":"Lower is higher quality."},
        "codec":{"enum":["auto","mpeg4","h264"],"default":"auto"},
        "hardware":{"type":"boolean","default":true,"description":"Try H.264 hardware encoding with software fallback. MPEG-4 uses CPU."},
        "audio":{"type":"boolean","default":true},"audio_track":track,"subtitles":{"type":"boolean","default":true}
    });
    let preview = tool(
        "render_preview",
        "Start a temporary MKV render using normal video export settings. Poll export_status with job_id. Read the file before disconnect or expiry.",
        movie.clone(),
        &[],
    );
    movie["path"] = path.clone();
    movie["overwrite"] = overwrite.clone();
    let job = json!({"job_id":{"type":"integer","minimum":1}});
    vec![
        preview,
        tool(
            "export_video",
            "Start full .mkv or .mp4 render from the selected video with current subtitles. Copies selected audio if compatible. Poll export_status. Omit FPS and dimensions for source timing and size.",
            movie,
            &["path"],
        ),
        tool(
            "export_audio",
            "Start full audio or an interval to .wav, .flac, .mp3 or .m4a. Seconds. Poll export_status.",
            json!({"path":path,"overwrite":overwrite,"audio_track":track,"start":{"type":"number","minimum":0},"duration":{"type":"number","exclusiveMinimum":0}}),
            &["path"],
        ),
        tool(
            "export_status",
            "Check a background export. Progress is 0..1. ETA is in seconds when available.",
            job.clone(),
            &["job_id"],
        ),
        tool(
            "cancel_export",
            "Request cancellation before publication. Poll export_status for cleanup.",
            job,
            &["job_id"],
        ),
    ]
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Options {
    path: Option<PathBuf>,
    overwrite: bool,
    format: Option<String>,
    codec: Option<String>,
    hardware: Option<bool>,
    width: Option<u32>,
    height: Option<u32>,
    fps: Option<u32>,
    quality: Option<u8>,
    audio: Option<bool>,
    audio_track: Option<usize>,
    subtitles: Option<bool>,
    start: Option<f64>,
    duration: Option<f64>,
}

pub struct Export {
    project: Box<Project>,
    options: Options,
    kind: Kind,
}
enum Kind {
    Video(video_export::Settings),
    Audio {
        track: usize,
        start: f64,
        duration: Option<f64>,
        total: f64,
    },
    Subtitles,
}

impl Export {
    pub fn new(
        name: &str,
        args: Value,
        project: &Project,
        info: Option<&crate::media::Info>,
    ) -> Result<Self> {
        let options: Options = serde_json::from_value(args)?;
        let o = &options;
        let ext = if name == "render_preview" {
            "mkv"
        } else {
            let path = o.path.as_ref().context("Missing path")?;
            ensure!(path.is_absolute(), "Use an absolute local path");
            path.extension()
                .and_then(|v| v.to_str())
                .context("Missing file extension")?
        }
        .to_ascii_lowercase();
        let kind = if name == "export_subtitles" {
            let format = o.format.as_deref().context("Missing format")?;
            let format = if format == "webvtt" { "vtt" } else { format };
            ensure!(
                super::authoring::FORMATS.contains(&format) && format == ext,
                "Use the requested subtitle format's extension"
            );
            Kind::Subtitles
        } else {
            let info = info.context("Load media first")?;
            let track = o.audio_track.or(info.selected_audio);
            ensure!(
                track.is_none_or(|i| info.audio_tracks.iter().any(|a| a.index == i)),
                "Unknown audio track"
            );
            if name == "export_audio" {
                ensure!(
                    matches!(ext.as_str(), "wav" | "flac" | "mp3" | "m4a"),
                    "Unsupported audio format"
                );
                let start = o.start.unwrap_or(0.);
                ensure!(
                    (0.0..info.duration).contains(&start)
                        && o.duration
                            .is_none_or(|d| d > 0. && d <= info.duration - start + 0.001),
                    "Invalid audio range"
                );
                Kind::Audio {
                    track: track.context("No audio")?,
                    start,
                    duration: o.duration,
                    total: o.duration.unwrap_or(info.duration - start),
                }
            } else {
                ensure!(matches!(ext.as_str(), "mkv" | "mp4"), "Use .mkv or .mp4");
                let codec = o.codec.as_deref().unwrap_or("auto");
                ensure!(matches!(codec, "auto" | "h264" | "mpeg4"), "Invalid codec");
                ensure!(
                    o.width
                        .is_none_or(|n| (2..=7680).contains(&n) && n % 2 == 0)
                        && o.height
                            .is_none_or(|n| (2..=4320).contains(&n) && n % 2 == 0),
                    "Use even video dimensions within bounds"
                );
                ensure!(
                    o.fps.is_none_or(|n| (1..=120).contains(&n))
                        && o.quality.is_none_or(|n| (1..=20).contains(&n)),
                    "Invalid quality or FPS"
                );
                Kind::Video(video_export::Settings {
                    width: o.width,
                    height: o.height,
                    fps: o.fps,
                    quality: o.quality.unwrap_or(4),
                    audio: o.audio.unwrap_or(true) && track.is_some(),
                    audio_track: track,
                    video_track: Some(info.selected_video.context("No video")?),
                    subtitles: o.subtitles.unwrap_or(true) && !project.cues.is_empty(),
                    use_gpu: o.hardware.unwrap_or(true) && codec != "mpeg4",
                    h264: codec == "h264",
                })
            }
        };
        Ok(Self {
            project: Box::new(project.clone()),
            options,
            kind,
        })
    }

    fn encode(&self, stage: &Path, job: &Job) -> Result<Vec<&'static str>> {
        let media = || self.project.media.as_deref().context("Missing media");
        match self.kind {
            Kind::Video(settings) => {
                video_export::render(
                    &self.project,
                    media()?,
                    stage,
                    settings,
                    Some(&job.cancel),
                    |u| {
                        let mut state = job.state.lock().unwrap();
                        match u {
                            video_export::Update::Progress(p) => state.progress = p,
                            video_export::Update::Encoder(e) => state.encoder = Some(e.label()),
                        }
                    },
                )?;
            }
            Kind::Audio {
                track,
                start,
                duration,
                total,
            } => audio(media()?, stage, track, start, duration, total, job)?,
            Kind::Subtitles => {
                return formats::PreparedExport::new(&self.project, stage, false)?.save();
            }
        }
        Ok(vec![])
    }
}

fn audio(
    source: &Path,
    stage: &Path,
    track: usize,
    start: f64,
    duration: Option<f64>,
    total: f64,
    job: &Job,
) -> Result<()> {
    let mut cmd = Command::new("ffmpeg");
    cmd.args([
        "-nostdin",
        "-y",
        "-v",
        "error",
        "-progress",
        "pipe:1",
        "-protocol_whitelist",
        "file",
        "-ss",
        &start.to_string(),
        "-i",
    ])
    .arg(source)
    .args(["-map", &format!("0:{track}"), "-vn"]);
    if let Some(duration) = duration {
        // Demuxer timestamps may round each packet to milliseconds. Count decoded samples for the cut.
        cmd.args(["-af", "asetpts=N/SR/TB", "-t", &duration.to_string()]);
    }
    let mut child = cmd
        .arg(stage)
        .stdout(Stdio::piped())
        .spawn()
        .context("Install FFmpeg for audio export")?;
    let stdout = child.stdout.take().unwrap();
    std::thread::scope(|scope| -> Result<()> {
        scope.spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some(us) = line
                    .strip_prefix("out_time_us=")
                    .and_then(|value| value.parse::<f64>().ok())
                {
                    job.state.lock().unwrap().progress = (us / 1e6 / total).clamp(0., 0.99);
                }
            }
        });
        loop {
            if job.cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                bail!("Canceled");
            }
            if let Some(status) = child.try_wait()? {
                ensure!(status.success(), "FFmpeg audio export failed ({status})");
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    })?;
    ensure!(
        crate::media::probe_media(stage)?.duration > 0.,
        "No audio in interval"
    );
    Ok(())
}

#[derive(Default)]
struct State {
    progress: f64,
    encoder: Option<&'static str>,
    error: Option<String>,
    finished: bool,
    output: Option<PathBuf>,
    warnings: Vec<&'static str>,
}

struct Job {
    id: u64,
    started: Instant,
    preview_client: Option<u32>,
    cancel: AtomicBool,
    state: Mutex<State>,
}

impl Job {
    fn run(&self, export: Export, stage: TempPath, keep: impl FnOnce(TempPath) -> Result<()>) {
        let result = export.encode(&stage, self);
        let mut state = self.state.lock().unwrap();
        if !self.cancel.load(Ordering::Relaxed) {
            let result = result.and_then(|warnings| {
                state.warnings = warnings;
                if let Some(path) = export.options.path {
                    if export.options.overwrite {
                        stage.persist(&path)
                    } else {
                        stage.persist_noclobber(&path)
                    }
                    .context("Publish export")?;
                    state.output = Some(path);
                } else {
                    let path = stage.to_path_buf();
                    keep(stage)?;
                    state.output = Some(path);
                }
                Ok(())
            });
            match result {
                Ok(()) => state.progress = 1.,
                Err(e) => state.error = Some(format!("{e:#}")),
            }
        } else {
            drop(stage);
        }
        state.finished = true;
    }

    fn status(&self, cancel: bool, client: u32) -> Result<Value> {
        ensure!(
            self.preview_client.is_none_or(|id| id == client),
            "Preview belongs to another client"
        );
        let mut state = self.state.lock().unwrap();
        if cancel && !state.finished {
            self.cancel.store(true, Ordering::Relaxed);
        }
        if self.preview_client.is_some() && state.output.as_ref().is_some_and(|p| !p.exists()) {
            state.output = None;
            state.error = Some("Temporary preview expired".into());
        }
        let canceled = self.cancel.load(Ordering::Relaxed);
        let status = match (state.finished, canceled) {
            (false, false) => "running",
            (false, true) => "canceling",
            (true, true) => "canceled",
            _ if state.error.is_some() => "failed",
            _ => "completed",
        };
        let progress = state.progress;
        let eta = if !state.finished && progress > 0. {
            Some(self.started.elapsed().as_secs_f64() * (1. - progress) / progress)
        } else {
            None
        };
        Ok(
            json!({"job_id":self.id,"status":status,"progress":progress,"eta_seconds":eta,"encoder":state.encoder,"path":state.output,"error":state.error,"warnings":state.warnings,"temporary":self.preview_client.is_some()}),
        )
    }
}

#[derive(Default)]
pub(super) struct Jobs(Mutex<VecDeque<Arc<Job>>>);

impl Jobs {
    pub fn start(&self, export: Export, files: &Files, client: u32) -> Result<Value> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mut jobs = self.0.lock().unwrap();
        ensure!(
            jobs.iter().all(|j| j.state.lock().unwrap().finished),
            "An export is already running"
        );
        let stage = if let Some(path) = &export.options.path {
            ensure!(
                export.options.overwrite || !path.try_exists()?,
                "Destination exists. Set overwrite=true to replace it."
            );
            if path.exists() {
                ensure!(path.is_file(), "Destination must be a regular file");
                ensure!(
                    export
                        .project
                        .media
                        .as_ref()
                        .and_then(|p| p.canonicalize().ok())
                        != Some(path.canonicalize()?),
                    "Cannot overwrite source media"
                );
            }
            let suffix = format!(".{}", path.extension().unwrap().to_string_lossy());
            tempfile::Builder::new()
                .prefix(".etherisub-export-")
                .suffix(&suffix)
                .tempfile_in(path.parent().context("Missing parent folder")?)?
                .into_temp_path()
        } else {
            files.create(".mkv")?
        };
        let job = Arc::new(Job {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            started: Instant::now(),
            preview_client: export.options.path.is_none().then_some(client),
            cancel: AtomicBool::new(false),
            state: Mutex::default(),
        });
        let worker = job.clone();
        let keep = files.keeper(client);
        std::thread::Builder::new()
            .name("mcp-export".into())
            .spawn(move || worker.run(export, stage, keep))?;
        let result = json!({"job_id":job.id,"status":"running"});
        jobs.push_back(job);
        if jobs.len() > 32 {
            jobs.pop_front();
        }
        Ok(result)
    }

    pub fn status(&self, id: u64, cancel: bool, client: u32) -> Result<Value> {
        let jobs = self.0.lock().unwrap();
        jobs.iter()
            .find(|job| job.id == id)
            .context("Unknown export job")?
            .status(cancel, client)
    }

    pub fn disconnect(&self, client: u32) {
        self.0.lock().unwrap().retain(|job| {
            if job.preview_client == Some(client) {
                // Serialize with publication so the disconnect event always follows a completed preview.
                let _guard = job.state.lock().unwrap();
                job.cancel.store(true, Ordering::Relaxed);
                false
            } else {
                true
            }
        });
    }
}
impl Drop for Jobs {
    fn drop(&mut self) {
        for job in self.0.get_mut().unwrap().iter() {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }
}
