use std::{
    fs::File,
    hash::{DefaultHasher, Hash, Hasher},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::model::Project;

const CHUNK: u64 = 1024 * 1024;
const RATE: u32 = 16_000;

const VIDEO_MAX: u32 = 60;
const AUDIO_MAX: u32 = 30;

pub fn tools() -> [Value; 4] {
    let subtitles = json!({"type":"boolean","default":false,"description":"Burn in current editor subtitles, including unsaved edits. Requires FFmpeg with libass."});
    let clip = |name: &str, description: &str, maximum: u32| {
        let mut properties = json!({
            "start":{"type":"number","minimum":0},
            "duration":{"type":"number","minimum":0.1,"maximum":maximum}
        });
        if name == "audio_clip" {
            properties["inline"] = json!({"type":"boolean","default":true,"description":"Include a native audio block as well as the file path."});
        } else {
            properties["subtitles"] = subtitles.clone();
        }
        json!({
            "name":name,"description":description,
            "inputSchema":{"type":"object","required":["start","duration"],"additionalProperties":false,
              "properties":properties}
        })
    };
    [
        clip(
            "video_clip",
            "Render a timed MP4 with selected sound if present. Returns an absolute local path for a video reader. Seconds. Read before disconnect or expiry. Requires ffmpeg.",
            VIDEO_MAX,
        ),
        clip(
            "audio_clip",
            "Extract the selected audio to a temporary mono 16 kHz WAV file. Times in seconds.",
            AUDIO_MAX,
        ),
        json!({
            "name":"video_frame",
            "description":"Extract a full-resolution PNG at time in seconds. Returns a temporary local path plus an inline image up to 45 MiB. Requires ffmpeg.",
            "inputSchema":{"type":"object","required":["time"],"properties":{"time":{"type":"number","minimum":0},"subtitles":subtitles},"additionalProperties":false}
        }),
        json!({
            "name":"video_stream",
            "description":"Raw container bytes for programmatic clients only. For viewing use video_clip instead. Append decoded blobs in order, sending stream and next_offset as offset until null.",
            "inputSchema":{"type":"object","additionalProperties":false,"properties":{
                "offset":{"type":"integer","minimum":0},"length":{"type":"integer","minimum":1,"maximum":CHUNK},"stream":{"type":"string"}
            }}
        }),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Range {
    #[serde(default)]
    offset: u64,
    length: Option<u64>,
    stream: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    time: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Clip {
    start: f64,
    duration: f64,
    inline: Option<bool>,
}

pub struct Source {
    pub path: PathBuf,
    pub duration: f64,
    pub video: Option<usize>,
    pub audio: Option<usize>,
    pub subtitles: Option<Box<Project>>,
}

// Only carry cues that can affect this request across the UI/worker boundary.
pub fn capture_subtitles(
    project: &Project,
    media: &crate::media::Info,
    name: &str,
    args: &mut Value,
) -> Result<Option<Box<Project>>> {
    if !matches!(name, "video_frame" | "video_clip") {
        return Ok(None);
    }
    let Some(enabled) = args.as_object_mut().and_then(|a| a.remove("subtitles")) else {
        return Ok(None);
    };
    if !enabled.as_bool().context("subtitles must be a boolean")? {
        return Ok(None);
    }
    let (start, end) = if name == "video_frame" {
        let frame: Frame = serde_json::from_value(args.clone())?;
        (frame.time, None)
    } else {
        let clip: Clip = serde_json::from_value(args.clone())?;
        (
            clip.start,
            Some(clip.start + clip.duration.min(f64::from(VIDEO_MAX))),
        )
    };
    let cues = project
        .cues
        .iter()
        .filter(|cue| {
            end.map_or_else(
                || cue.contains(start),
                |end| cue.end > start && cue.start < end,
            )
        })
        .cloned()
        .collect();
    let mut rendering = project.rendering.clone();
    if !media.fonts.is_empty() {
        let fonts = &mut std::sync::Arc::make_mut(&mut rendering).fonts;
        std::sync::Arc::make_mut(fonts).extend(media.fonts.iter().cloned());
    }
    Ok(Some(Box::new(Project {
        width: project.width,
        height: project.height,
        canvas_from_video: project.canvas_from_video,
        fps: project.fps,
        frames: project.frames.clone(),
        styles: project.styles.clone(),
        rendering,
        cues,
        ..Project::default()
    })))
}

impl Source {
    pub(super) fn read(
        self,
        name: &str,
        args: Value,
        files: &super::files::Files,
        client: u32,
    ) -> Result<Value> {
        ensure!(self.path.is_file(), "The active media file is unavailable");
        if name == "video_stream" {
            ensure!(self.video.is_some(), "No video loaded");
            return stream(&self.path, serde_json::from_value(args)?);
        }
        let (start, duration, inline) = if name == "video_frame" {
            let frame: Frame = serde_json::from_value(args)?;
            (frame.time, None, true)
        } else {
            let clip: Clip = serde_json::from_value(args)?;
            let maximum = if name == "audio_clip" {
                AUDIO_MAX
            } else {
                VIDEO_MAX
            };
            ensure!(
                clip.inline.is_none() || name == "audio_clip",
                "Only audio supports inline"
            );
            ensure!(
                (0.1..=f64::from(maximum)).contains(&clip.duration),
                "Invalid duration"
            );
            (
                clip.start,
                Some(clip.duration.min(self.duration - clip.start)),
                clip.inline.unwrap_or(true),
            )
        };
        ensure!((0.0..self.duration).contains(&start), "Time outside media");
        let mut info = json!({"start":start,"expires_in_seconds":super::files::LIFETIME.as_secs()});
        if let Some(duration) = duration {
            info["duration"] = json!(duration);
            info["audio_track"] = json!(self.audio);
        }
        let mut extra = None;
        let output = match name {
            "audio_clip" => {
                let track = self.audio.context("No audio track selected")?;
                let pcm = crate::media::audio_excerpt(
                    &self.path,
                    track,
                    start,
                    duration.context("Missing duration")?,
                    RATE,
                )?;
                let bytes = wav(&pcm);
                let output = files.create(".wav")?;
                std::fs::write(&output, &bytes)?;
                if inline {
                    extra = Some(
                        json!({"type":"audio","mimeType":"audio/wav","data":STANDARD.encode(bytes)}),
                    );
                }
                output
            }
            "video_frame" | "video_clip" => {
                let video = self.video.context("No video loaded")?;
                info["video_track"] = json!(video);
                info["subtitles"] = json!(self.subtitles.is_some());
                let output = files.create(if duration.is_some() { ".mp4" } else { ".png" })?;
                render(
                    &self.path,
                    video,
                    self.audio,
                    start,
                    duration,
                    self.subtitles,
                    &output,
                )?;
                if duration.is_none() {
                    // Leave room for base64 expansion and metadata in the 64 MiB response.
                    let size = output.metadata()?.len();
                    ensure!(size > 0, "No frame at this time");
                    if size <= 45 * 1024 * 1024 {
                        let bytes = std::fs::read(&output)?;
                        extra = Some(
                            json!({"type":"image","mimeType":"image/png","data":STANDARD.encode(bytes)}),
                        );
                    }
                    info["inline"] = json!(extra.is_some());
                } else {
                    info["has_audio"] = json!(self.audio.is_some());
                }
                output
            }
            _ => bail!("Unknown media tool"),
        };
        info["path"] = json!(output.to_str().context("Unsupported temporary path")?);
        files.keep(client, output)?;
        let mut content = vec![json!({"type":"text","text":info.to_string()})];
        content.extend(extra);
        Ok(json!({"content":content}))
    }
}

fn resource(uri: String, mime: &str, data: &[u8]) -> Value {
    json!({"type":"resource","resource":{"uri":uri,"mimeType":mime,"blob":STANDARD.encode(data)}})
}

fn stream(path: &Path, range: Range) -> Result<Value> {
    let mut file = File::open(path)?;
    let meta = file.metadata()?;
    let total = meta.len();
    let mut hash = DefaultHasher::new();
    (path, total, meta.modified()?).hash(&mut hash);
    let id = format!("{:016x}", hash.finish());
    let offset = range.offset;
    ensure!(
        range.stream.as_ref() == Some(&id) || (range.stream.is_none() && offset == 0),
        "Stream changed. Restart at offset 0"
    );
    let length = range.length.unwrap_or(CHUNK);
    ensure!(
        (1..=CHUNK).contains(&length) && offset < total,
        "Invalid video byte range"
    );
    let mut data = vec![0; length.min(total - offset) as usize];
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(&mut data)?;
    let end = offset + data.len() as u64;
    let mime = match path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "mp4" | "m4v" => "video/mp4",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "avi" => "video/x-msvideo",
        _ => "application/octet-stream",
    };
    let info = json!({"stream":id,"offset":offset,"total":total,"next_offset":(end<total).then_some(end),"mimeType":mime});
    let blob = resource(
        format!("etherisub://video/{id}/{offset}"),
        if data.len() as u64 == total {
            mime
        } else {
            "application/octet-stream"
        },
        &data,
    );
    Ok(json!({"content":[{"type":"text","text":info.to_string()},blob]}))
}

fn wav(pcm: &[i16]) -> Vec<u8> {
    let size = (pcm.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + size as usize);
    bytes.extend(b"RIFF");
    bytes.extend((36 + size).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes()); // PCM
    bytes.extend(1u16.to_le_bytes()); // mono
    bytes.extend(RATE.to_le_bytes());
    bytes.extend((RATE * 2).to_le_bytes());
    bytes.extend(2u16.to_le_bytes());
    bytes.extend(16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend(size.to_le_bytes());
    for sample in pcm {
        bytes.extend(sample.to_le_bytes());
    }
    bytes
}

fn render(
    path: &Path,
    video: usize,
    audio: Option<usize>,
    start: f64,
    duration: Option<f64>,
    subtitles: Option<Box<Project>>,
    output: &Path,
) -> Result<()> {
    let mut command = Command::new("ffmpeg");
    let mut filters = Vec::new();
    if duration.is_some() {
        filters.push(
            "fps=24,scale=640:360:force_original_aspect_ratio=decrease:force_divisible_by=2"
                .to_owned(),
        );
    }
    // Keep filter filenames constant even if the system temp path contains
    // characters with special meaning in FFmpeg's filter syntax.
    let _scratch = if let Some(mut project) = subtitles.filter(|p| !p.cues.is_empty()) {
        let dir = tempfile::tempdir_in(output.parent().context("Missing output folder")?)?;
        command.current_dir(dir.path());
        let mut filter = String::from("ass=clip.ass");
        if !project.rendering.fonts.is_empty() {
            let fonts = std::mem::take(&mut std::sync::Arc::make_mut(&mut project.rendering).fonts);
            let folder = dir.path().join("fonts");
            std::fs::create_dir(&folder)?;
            for (i, font) in fonts.iter().enumerate() {
                std::fs::write(folder.join(format!("{i}.ttf")), font.bytes.as_ref())?;
            }
            filter.push_str(":fontsdir=fonts");
        }
        let mut script = Vec::new();
        if duration.is_some() {
            crate::formats::encode(&project, crate::formats::Format::Ass, &mut script)?;
        } else {
            crate::formats::write_preview(&crate::libass::snapshot(&project, start), &mut script)?;
        }
        std::fs::write(dir.path().join("clip.ass"), script)?;
        // Seek before decoding, restore project time for libass, then rebase
        // timestamps for the clip. One filter instance caches glyphs and layouts.
        filters.push(format!(
            "settb=AVTB,setpts=PTS+{start}/TB,{filter},setpts=PTS-{start}/TB"
        ));
        Some(dir)
    } else {
        None
    };
    command
        .args([
            "-nostdin",
            "-y",
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-filter_threads",
            "2",
            "-ss",
            &start.to_string(),
            "-i",
        ])
        .arg(std::path::absolute(path)?)
        .args([
            "-map",
            &format!("0:{video}"),
            "-map_metadata",
            "-1",
            "-map_chapters",
            "-1",
        ]);
    if !filters.is_empty() {
        command.args(["-vf", &filters.join(",")]);
    }
    if let Some(duration) = duration {
        command.args(["-t", &duration.to_string()]);
        if let Some(track) = audio {
            command.args([
                "-map",
                &format!("0:{track}"),
                "-c:a",
                "aac",
                "-ac",
                "1",
                "-b:a",
                "96k",
            ]);
        }
        command.args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-maxrate",
            "2M",
            "-bufsize",
            "2M",
            "-movflags",
            "+faststart",
        ]);
    } else {
        command.args(["-frames:v", "1", "-c:v", "png", "-update", "1"]);
    }
    let mut child = command
        .args(["-threads", "2"])
        .arg(output)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .context("Install ffmpeg to extract video")?;
    let deadline = Instant::now() + Duration::from_secs(22);
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "FFmpeg failed to render this interval");
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Video encoding timed out. Try a shorter interval");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if duration.is_some() {
        ensure!(
            crate::media::probe_video_size(output)?.is_some(),
            "No video in interval"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn original_stream_ranges_are_bounded_and_pinned() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("source.mp4");
        std::fs::write(&path, b"0123456789")?;
        let (_directory, files) = super::super::files::Files::start()?;
        let read = |args| {
            Source {
                path: path.clone(),
                duration: 4.,
                video: Some(0),
                audio: None,
                subtitles: None,
            }
            .read("video_stream", args, &files, 1)
        };
        let first = read(json!({"length":4}))?;
        let meta: Value = serde_json::from_str(first["content"][0]["text"].as_str().unwrap())?;
        assert_eq!(meta["next_offset"], 4);
        let second = read(json!({"offset":4,"stream":meta["stream"]}))?;
        assert_eq!(
            second["content"][1]["resource"]["blob"],
            STANDARD.encode(b"456789")
        );
        for bad in [
            json!({"length":CHUNK+1}),
            json!({"path":"other"}),
            json!({"offset":4}),
            json!({"offset":4,"stream":"wrong"}),
        ] {
            assert!(read(bad).is_err());
        }
        std::fs::write(&path, b"different file")?;
        assert!(read(json!({"offset":4,"stream":meta["stream"]})).is_err());
        Ok(())
    }

    #[test]
    fn mono_wav_contains_little_endian_pcm() {
        let bytes = wav(&[-1, 0, 256]);
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(&bytes[24..28], &16000u32.to_le_bytes());
        assert_eq!(&bytes[40..], &[6, 0, 0, 0, 255, 255, 0, 0, 0, 1]);
    }
}
