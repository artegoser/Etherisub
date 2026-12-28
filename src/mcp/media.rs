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

const CHUNK: u64 = 1024 * 1024;
const RATE: u32 = 16_000;

pub fn tools() -> [Value; 3] {
    let clip = |name: &str, description: &str, maximum: u32| {
        json!({
            "name":name,"description":description,
            "inputSchema":{"type":"object","required":["start","duration"],"additionalProperties":false,
              "properties":{"start":{"type":"number","minimum":0},"duration":{"type":"number","minimum":0.1,"maximum":maximum}}}
        })
    };
    [
        json!({
            "name":"video_stream",
            "description":"Stream the open video file including its original tracks. Start with {}. Append each decoded resource blob in order, sending stream and next_offset as offset until next_offset is null. For a playable time range use video_clip.",
            "inputSchema":{"type":"object","additionalProperties":false,"properties":{
                "offset":{"type":"integer","minimum":0},"length":{"type":"integer","minimum":1,"maximum":CHUNK},"stream":{"type":"string"}
            }}
        }),
        clip(
            "video_clip",
            "Get a playable MP4 excerpt of the open video with selected audio, in seconds. Requires ffmpeg on PATH. Use consecutive intervals to continue.",
            10,
        ),
        clip(
            "audio_clip",
            "Listen to the selected audio track as mono 16 kHz WAV. Start and duration in seconds.",
            30,
        ),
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
struct Clip {
    start: f64,
    duration: f64,
}

pub struct Source {
    pub path: PathBuf,
    pub duration: f64,
    pub video: Option<usize>,
    pub audio: Option<usize>,
}

impl Source {
    pub fn read(self, name: &str, args: Value) -> Result<Value> {
        ensure!(self.path.is_file(), "The active media file is unavailable");

        if name == "video_stream" {
            ensure!(self.video.is_some(), "No video loaded");
            return stream(&self.path, serde_json::from_value(args)?);
        }
        let Clip { start, duration } = serde_json::from_value(args)?;
        let max = if name == "audio_clip" { 30. } else { 10. };
        ensure!(
            start >= 0. && start < self.duration && (0.1..=max).contains(&duration),
            "Choose a valid media interval of 0.1 to {max} seconds"
        );
        let duration = duration.min(self.duration - start);
        let info = json!({"start":start,"duration":duration,"audio_track":self.audio});
        let content = match name {
            "audio_clip" => {
                let track = self.audio.context("No audio track selected")?;
                let pcm = crate::media::audio_excerpt(&self.path, track, start, duration, RATE)?;
                json!({"type":"audio","mimeType":"audio/wav","data":STANDARD.encode(wav(&pcm))})
            }
            "video_clip" => {
                let video = self.video.context("No video loaded")?;
                let data = video_clip(&self.path, video, self.audio, start, duration)?;
                resource(
                    format!("etherisub://clip/{start}/{duration}.mp4"),
                    "video/mp4",
                    &data,
                )
            }
            _ => bail!("Unknown media tool"),
        };
        Ok(json!({"content":[{"type":"text","text":info.to_string()},content]}))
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

fn video_clip(
    path: &Path,
    video: usize,
    audio: Option<usize>,
    start: f64,
    duration: f64,
) -> Result<Vec<u8>> {
    let dir = tempfile::tempdir()?;
    let output = dir.path().join("clip.mp4");
    let mut command = Command::new("ffmpeg");
    command
        .args([
            "-nostdin",
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-ss",
            &start.to_string(),
            "-i",
        ])
        .arg(path)
        .args([
            "-t",
            &duration.to_string(),
            "-map",
            &format!("0:{video}"),
            "-map_metadata",
            "-1",
            "-map_chapters",
            "-1",
        ]);
    if let Some(track) = audio {
        command.args([
            "-map",
            &format!("0:{track}"),
            "-c:a",
            "aac",
            "-ac",
            "1",
            "-b:a",
            "64k",
        ]);
    }
    let mut child = command
        .args([
            "-vf",
            "scale=640:360:force_original_aspect_ratio=decrease:force_divisible_by=2,fps=24",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-pix_fmt",
            "yuv420p",
            "-threads",
            "2",
            "-maxrate",
            "2M",
            "-bufsize",
            "2M",
            "-fs",
            "6000000",
            "-movflags",
            "+faststart",
        ])
        .arg(&output)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .context("Install ffmpeg with H.264 support or use video_stream")?;
    let deadline = Instant::now() + Duration::from_secs(18);
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(
                status.success(),
                "Could not encode this interval. Check FFmpeg H.264 support or use video_stream"
            );
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Video encoding timed out. Try a shorter interval");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    ensure!(
        crate::media::probe_video_size(&output)?.is_some(),
        "No video frames in interval"
    );
    Ok(std::fs::read(output)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn original_stream_ranges_are_bounded_and_pinned() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("source.mp4");
        std::fs::write(&path, b"0123456789")?;
        let read = |args| {
            Source {
                path: path.clone(),
                duration: 4.,
                video: Some(0),
                audio: None,
            }
            .read("video_stream", args)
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
