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

pub fn tools() -> [Value; 6] {
    let subtitles = json!({"type":"boolean","default":false,"description":"Burn in current editor subtitles, including unsaved edits. Requires FFmpeg with libass."});
    let tiled = json!({"type":"boolean","default":false,"description":"Return a PNG overview with absolute times in row-major order. For clips this adds a preview alongside the MP4 at roughly one frame per second. For stills it combines the requested frames."});
    let clip = |name: &str, description: &str, maximum: u32| {
        let mut properties = json!({
            "start":{"type":"number","minimum":0},
            "duration":{"type":"number","minimum":0.1,"maximum":maximum}
        });
        if name == "audio_clip" {
            properties["inline"] = json!({"type":"boolean","default":true,"description":"Include a native audio block as well as the file path."});
        } else if name == "video_clip" {
            properties["width"] = json!({"type":"integer","minimum":16,"maximum":3840,"default":640,"description":"Bounding box width in pixels. Aspect ratio is preserved."});
            properties["height"] =
                json!({"type":"integer","minimum":16,"maximum":2160,"default":360});
            properties["fps"] = json!({"type":"number","minimum":1,"maximum":60,"default":24});
            properties["quality"] = json!({"type":"integer","minimum":0,"maximum":51,"default":23,"description":"H.264 CRF. Lower values retain more detail."});
            properties["audio"] = json!({"type":"boolean","default":true});
            properties["subtitles"] = subtitles.clone();
            properties["tiled"] = tiled.clone();
        }
        json!({
            "name":name,"description":description,
            "inputSchema":{"type":"object","required":["start","duration"],"additionalProperties":false,
              "properties":properties}
        })
    };
    [
        clip(
            "audio_activity",
            "Estimate speech, silence and other sound on the selected audio track. Returns contiguous absolute intervals in seconds without audio.",
            AUDIO_MAX,
        ),
        clip(
            "detect_scene_changes",
            "Detect hard cuts on the selected video track. Returns absolute timestamps in seconds.",
            VIDEO_MAX,
        ),
        clip(
            "video_clip",
            "Render an MP4 (seconds). If you can read video, open the path directly for scene timing, with synchronized audio when supported. Otherwise use video_frame, audio_clip or get_context according to your capabilities. Read before disconnect or expiry. Requires ffmpeg.",
            VIDEO_MAX,
        ),
        clip(
            "audio_clip",
            "Extract selected audio to a temporary mono 16 kHz WAV file. For timing without audio input, use audio_activity. Times in seconds.",
            AUDIO_MAX,
        ),
        json!({
            "name":"video_frame",
            "description":"Request a still at time or up to 12 PNGs at times (seconds) in request order. Use tiled for an overview or when you can read images but not video. For timing prefer video_clip if supported. Images inline up to 45 MiB total. Requires ffmpeg.",
            "inputSchema":{"type":"object","oneOf":[{"required":["time"]},{"required":["times"]}],"properties":{"times":{"type":"array","minItems":1,"maxItems":12,"items":{"type":"number","minimum":0}},"time":{"type":"number","minimum":0},"subtitles":subtitles,"tiled":tiled},"additionalProperties":false}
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
    time: Option<f64>,
    times: Option<Vec<f64>>,
    #[serde(default)]
    tiled: bool,
}

impl Frame {
    fn parse(args: Value, duration: f64) -> Result<(Vec<f64>, bool)> {
        let Self { time, times, tiled } = serde_json::from_value(args)?;
        let times = match (time, times) {
            (Some(at), None) => vec![at],
            (None, Some(times)) => times,
            _ => bail!("Supply time or times"),
        };
        ensure!(
            (1..=12).contains(&times.len()) && times.iter().all(|t| (0.0..duration).contains(t)),
            "Expected 1 to 12 timestamps within media"
        );
        Ok((times, tiled))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Clip {
    start: f64,
    duration: f64,
    inline: Option<bool>,
    width: Option<u32>,
    height: Option<u32>,
    fps: Option<f64>,
    quality: Option<u8>,
    audio: Option<bool>,
    #[serde(default)]
    tiled: bool,
}
impl Clip {
    fn tile_stride(&self) -> u32 {
        self.fps.unwrap_or(24.).round() as u32
    }

    fn filter(&self) -> Result<String> {
        let width = self.width.unwrap_or(640);
        let height = self.height.unwrap_or(360);
        let fps = self.fps.unwrap_or(24.);
        ensure!(
            (16..=3840).contains(&width)
                && (16..=2160).contains(&height)
                && (1.0..=60.).contains(&fps)
                && self.quality.unwrap_or(23) <= 51,
            "Invalid video dimensions, fps or quality"
        );
        Ok(format!(
            "fps={fps},scale={width}:{height}:force_original_aspect_ratio=decrease:force_divisible_by=2"
        ))
    }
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
    let ranges = if name == "video_frame" {
        Frame::parse(args.clone(), media.duration)?
            .0
            .into_iter()
            .map(|t| (t, None))
            .collect()
    } else {
        let clip: Clip = serde_json::from_value(args.clone())?;
        vec![(
            clip.start,
            Some(clip.start + clip.duration.min(f64::from(VIDEO_MAX))),
        )]
    };
    let cues = project
        .cues
        .iter()
        .filter(|cue| {
            ranges.iter().any(|&(start, end)| {
                end.map_or_else(
                    || cue.contains(start),
                    |end| cue.end > start && cue.start < end,
                )
            })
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
        let deadline = Instant::now() + Duration::from_secs(22);
        let mut content = Vec::new();
        let mut keep =
            |output: tempfile::TempPath, mut info: Value, inline: Option<Value>| -> Result<()> {
                info["path"] = json!(output.to_str().context("Unsupported temporary path")?);
                info["expires_in_seconds"] = json!(super::files::LIFETIME.as_secs());
                files.keep(client, output)?;
                content.push(json!({"type":"text","text":info.to_string()}));
                content.extend(inline);
                Ok(())
            };
        if name == "video_frame" {
            let video = self.video.context("No video loaded")?;
            let mut budget = 45 * 1024 * 1024;
            let (times, tiled) = Frame::parse(args, self.duration)?;
            if tiled {
                let output = files.create(".png")?;
                let tiles = tempfile::tempfile()?;
                for &start in &times {
                    self.render(video, start, None, &output, Some(&tiles), deadline)?;
                }
                let (info, inline) = self.sheet(tiles, &output, video, &times)?;
                keep(output, info, Some(inline))?;
                return Ok(json!({"content":content}));
            }
            for start in times {
                let output = files.create(".png")?;
                self.render(video, start, None, &output, None, deadline)?;
                let size = output.metadata()?.len();
                ensure!(size > 0, "No frame at this time");
                let inline = if size <= budget {
                    budget -= size;
                    Some(
                        json!({"type":"image","mimeType":"image/png","data":STANDARD.encode(std::fs::read(&output)?)}),
                    )
                } else {
                    None
                };
                keep(
                    output,
                    json!({"start":start,"video_track":video,"subtitles":self.subtitles.is_some(),"inline":inline.is_some()}),
                    inline,
                )?;
            }
            return Ok(json!({"content":content}));
        }
        let mut clip: Clip = serde_json::from_value(args)?;
        let start = clip.start;
        let maximum = if matches!(name, "audio_clip" | "audio_activity") {
            AUDIO_MAX
        } else {
            VIDEO_MAX
        };
        ensure!((0.0..self.duration).contains(&start), "Time outside media");
        ensure!(
            (0.1..=f64::from(maximum)).contains(&clip.duration),
            "Invalid duration"
        );
        ensure!(
            clip.inline.is_none() || name == "audio_clip",
            "Only audio_clip supports inline"
        );
        ensure!(
            name == "video_clip"
                || (clip.audio.is_none()
                    && clip.fps.is_none()
                    && clip.width.is_none()
                    && clip.height.is_none()
                    && clip.quality.is_none()
                    && !clip.tiled),
            "Options require video_clip"
        );
        clip.duration = clip.duration.min(self.duration - start);
        let mut info = json!({"start":start,"duration":clip.duration});
        match name {
            "audio_clip" | "audio_activity" => {
                let track = self.audio.context("No audio track selected")?;
                let pcm =
                    crate::media::audio_excerpt(&self.path, track, start, clip.duration, RATE)?;
                info["audio_track"] = json!(track);
                if name == "audio_activity" {
                    info["intervals"] = activity(&pcm, start);
                    return super::Reply::Text(info).content(files, client);
                }
                let bytes = wav(&pcm);
                let output = files.create(".wav")?;
                std::fs::write(&output, &bytes)?;
                let inline = clip.inline.unwrap_or(true).then(
                    || json!({"type":"audio","mimeType":"audio/wav","data":STANDARD.encode(bytes)}),
                );
                keep(output, info, inline)?;
            }
            "video_clip" | "detect_scene_changes" => {
                let video = self.video.context("No video loaded")?;
                info["video_track"] = json!(video);
                if name == "detect_scene_changes" {
                    info["cuts"] = json!(self.cuts(video, &clip, deadline)?);
                    return super::Reply::Text(info).content(files, client);
                }
                let output = files.create(".mp4")?;
                let tiles = clip.tiled.then(tempfile::tempfile).transpose()?;
                self.render(video, start, Some(&clip), &output, tiles.as_ref(), deadline)?;
                let audio = self.audio.filter(|_| clip.audio.unwrap_or(true));
                info["audio_track"] = json!(audio);
                info["has_audio"] = json!(audio.is_some());
                info["subtitles"] = json!(self.subtitles.is_some());
                keep(output, info, None)?;
                if let Some(tiles) = tiles {
                    let output = files.create(".png")?;
                    let count = tiles.metadata()?.len() as usize / TILE_BYTES;
                    let step = f64::from(clip.tile_stride()) / clip.fps.unwrap_or(24.);
                    let times: Vec<_> = (0..count).map(|i| start + i as f64 * step).collect();
                    let (info, inline) = self.sheet(tiles, &output, video, &times)?;
                    keep(output, info, Some(inline))?;
                }
            }
            _ => bail!("Unknown media tool"),
        }
        Ok(json!({"content":content}))
    }

    fn cuts(&self, video: usize, clip: &Clip, deadline: Instant) -> Result<Vec<f64>> {
        let mut log = tempfile::tempfile()?;
        let mut command = Command::new("ffmpeg");
        command
            .args([
                "-nostdin",
                "-v",
                "error",
                "-protocol_whitelist",
                "file",
                "-ss",
                &clip.start.to_string(),
                "-t",
                &clip.duration.to_string(),
                "-i",
            ])
            .arg(&self.path)
            .args([
                "-map",
                &format!("0:{video}"),
                "-an",
                "-vf",
                "scale=256:-2,select='gt(scene,0.3)',metadata=print:key=lavfi.scene_score:file=-",
                "-f",
                "null",
                "-",
            ])
            .stdout(Stdio::from(log.try_clone()?));
        run_ffmpeg(command, deadline)?;
        log.rewind()?;
        let mut data = String::new();
        log.read_to_string(&mut data)?;
        data.lines()
            .filter_map(|s| s.split_once("pts_time:"))
            .map(|(_, pts)| Ok(clip.start + pts.trim().parse::<f64>()?))
            .collect()
    }
}

// Use the same speech network as synchronization. Low energy is a separate
// condition: a confident non-speech score alone does not imply silence.
fn activity(pcm: &[i16], start: f64) -> Value {
    let mut features = track_sync::AudioFeatures::new(track_sync::Method::Subaligner);
    let frame = RATE as usize / 50;
    for (i, samples) in pcm.chunks(frame).enumerate() {
        let stereo = samples
            .iter()
            .map(|&s| [f32::from(s) / 32768.; 2])
            .collect::<Vec<_>>();
        features.push((i * frame) as i64, &stereo);
    }
    let analysis = features.finish();
    let mut intervals = Vec::<Value>::new();
    for (i, samples) in pcm.chunks(frame).enumerate() {
        let energy =
            samples.iter().map(|&s| f32::from(s).powi(2)).sum::<f32>() / samples.len() as f32;
        let kind = if energy < 10000. {
            "silence"
        } else if analysis.dialogue_scores()[i] >= 0.5 {
            "speech"
        } else {
            "other"
        };
        let at = start + (i * frame) as f64 / f64::from(RATE);
        let end = at + samples.len() as f64 / f64::from(RATE);
        if let Some(last) = intervals.last_mut()
            && last["kind"] == kind
        {
            last["end"] = json!(end);
        } else {
            intervals.push(json!({"kind":kind,"start":at,"end":end}));
        }
    }
    json!(intervals)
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

const TILE_WIDTH: usize = 320;
const TILE_HEIGHT: usize = 180;
const TILE_BYTES: usize = TILE_WIDTH * TILE_HEIGHT * 3;

impl Source {
    fn sheet(
        &self,
        mut tiles: File,
        output: &Path,
        video: usize,
        times: &[f64],
    ) -> Result<(Value, Value)> {
        let count = times.len();
        ensure!(
            count > 0 && tiles.metadata()?.len() == (count * TILE_BYTES) as u64,
            "Missing preview frames"
        );
        let columns = (count as f64).sqrt().ceil() as usize;
        let rows = count.div_ceil(columns);
        let width = columns * TILE_WIDTH;
        let height = rows * TILE_HEIGHT;
        let mut pixels = vec![0; width * height * 3];
        tiles.rewind()?;
        for i in 0..count {
            let x = i % columns * TILE_WIDTH;
            let y = i / columns * TILE_HEIGHT;
            for row in y..y + TILE_HEIGHT {
                let start = (row * width + x) * 3;
                tiles.read_exact(&mut pixels[start..start + TILE_WIDTH * 3])?;
            }
        }
        image::save_buffer(
            output,
            &pixels,
            width as u32,
            height as u32,
            image::ColorType::Rgb8,
        )?;
        let info = json!({"tiled":true,"columns":columns,"rows":rows,"times":times,
            "video_track":video,"subtitles":self.subtitles.is_some(),"inline":true});
        let inline = json!({"type":"image","mimeType":"image/png","data":STANDARD.encode(std::fs::read(output)?)});
        Ok((info, inline))
    }

    fn render(
        &self,
        video: usize,
        start: f64,
        clip: Option<&Clip>,
        output: &Path,
        tiles: Option<&File>,
        deadline: Instant,
    ) -> Result<()> {
        let mut command = Command::new("ffmpeg");
        let mut filters = Vec::new();
        if let Some(clip) = clip {
            filters.push(clip.filter()?);
        }
        // Keep filter filenames constant even if the system temp path contains
        // characters with special meaning in FFmpeg's filter syntax.
        let _scratch = if let Some(mut project) = self
            .subtitles
            .as_deref()
            .filter(|p| !p.cues.is_empty())
            .cloned()
        {
            let dir = tempfile::tempdir_in(output.parent().context("Missing output folder")?)?;
            command.current_dir(dir.path());
            let mut filter = String::from("ass=clip.ass");
            if !project.rendering.fonts.is_empty() {
                let fonts =
                    std::mem::take(&mut std::sync::Arc::make_mut(&mut project.rendering).fonts);
                let folder = dir.path().join("fonts");
                std::fs::create_dir(&folder)?;
                for (i, font) in fonts.iter().enumerate() {
                    std::fs::write(folder.join(format!("{i}.ttf")), font.bytes.as_ref())?;
                }
                filter.push_str(":fontsdir=fonts");
            }
            let mut script = Vec::new();
            if clip.is_some() {
                crate::formats::encode(&project, crate::formats::Format::Ass, &mut script)?;
            } else {
                crate::formats::write_preview(
                    &crate::libass::snapshot(&project, start),
                    &mut script,
                )?;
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
            .arg(std::path::absolute(&self.path)?)
            .args(["-map_metadata", "-1", "-map_chapters", "-1"]);
        let scale = format!(
            "scale={TILE_WIDTH}:{TILE_HEIGHT}:force_original_aspect_ratio=decrease,pad={TILE_WIDTH}:{TILE_HEIGHT}:(ow-iw)/2:(oh-ih)/2"
        );
        if let Some(tiles) = tiles {
            command.stdout(tiles.try_clone()?);
        }
        if let (Some(clip), Some(_)) = (clip, tiles) {
            // Share decoding and subtitle rendering with the MP4. Only scale sampled frames.
            let graph = format!(
                "[0:{video}]{},split[main][sample];[sample]trim=duration={},select='not(mod(n,{}))',{scale}[tiles]",
                filters.join(","),
                clip.duration,
                clip.tile_stride()
            );
            command.args([
                "-filter_complex_threads",
                "2",
                "-filter_complex",
                &graph,
                "-map",
                "[main]",
            ]);
        } else {
            command.args(["-map", &format!("0:{video}")]);
            if tiles.is_some() {
                filters.push(scale);
            }
            if !filters.is_empty() {
                command.args(["-vf", &filters.join(",")]);
            }
        }
        if let Some(clip) = clip {
            command.args(["-t", &clip.duration.to_string()]);
            if let Some(track) = self.audio.filter(|_| clip.audio.unwrap_or(true)) {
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
                "-crf",
                &clip.quality.unwrap_or(23).to_string(),
                "-movflags",
                "+faststart",
            ]);
            command.args(["-threads", "2"]).arg(output);
            if tiles.is_some() {
                command.args(["-map", "[tiles]"]);
            }
        } else {
            command.args(["-frames:v", "1"]);
            if tiles.is_none() {
                command
                    .args(["-c:v", "png", "-update", "1", "-threads", "2"])
                    .arg(output);
            }
        }
        if tiles.is_some() {
            command.args([
                "-fps_mode",
                "passthrough",
                "-pix_fmt",
                "rgb24",
                "-threads",
                "1",
                "-f",
                "rawvideo",
                "pipe:1",
            ]);
        } else {
            command.stdout(Stdio::null());
        }
        run_ffmpeg(command, deadline)?;
        if clip.is_some() {
            ensure!(
                crate::media::probe_video_size(output)?.is_some(),
                "No video in interval"
            );
        }
        Ok(())
    }
}
fn run_ffmpeg(mut command: Command, deadline: Instant) -> Result<()> {
    let mut child = command
        .stdin(Stdio::null())
        .spawn()
        .context("Install ffmpeg to extract video")?;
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
