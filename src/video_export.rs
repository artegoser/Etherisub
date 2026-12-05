mod hardware;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use ff::format::Pixel;
use ff::software::scaling;
use ff::{Rational, Rescale, codec, decoder, encoder, format, frame};
use ffmpeg_next as ff;

use crate::libass;
use crate::model::Project;
use crate::subtitle_tracks::{copy_metadata, copy_stream, origin, read_packet, write_packet};

const TIME_BASE: Rational = Rational(1, 1000);
const MICROSECONDS: Rational = Rational(1, 1_000_000);
const ASS_TIME_STEP: f64 = 0.01;

#[derive(Clone, Copy)]
pub struct Settings {
    pub height: Option<u32>,
    pub quality: u8,
    pub audio: bool,
    pub use_gpu: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            height: None,
            quality: 4,
            audio: true,
            use_gpu: true,
        }
    }
}

#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Video render canceled")
    }
}

impl std::error::Error for Cancelled {}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Cpu,
    Vaapi,
}

impl Backend {
    pub fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU · MPEG-4",
            Self::Vaapi => "GPU · H.264 (VA-API)",
        }
    }
}

pub enum Update {
    Encoder(Backend),
    Progress(f64),
}

#[derive(Debug)]
struct HardwareError(anyhow::Error);

impl std::fmt::Display for HardwareError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GPU encoder failed ({:#})", self.0)
    }
}

impl std::error::Error for HardwareError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.0.as_ref())
    }
}

fn check_cancel(cancel: Option<&AtomicBool>) -> Result<()> {
    ensure!(
        cancel.is_none_or(|cancel| !cancel.load(Ordering::Relaxed)),
        Cancelled
    );
    Ok(())
}

pub fn render(
    project: &Project,
    source: &Path,
    destination: &Path,
    settings: Settings,
    cancel: Option<&AtomicBool>,
    mut update: impl FnMut(Update),
) -> Result<()> {
    check_cancel(cancel)?;
    ff::init()?;
    project.validate()?;
    ensure!(
        (1..=20).contains(&settings.quality),
        "Quality must be between 1 and 20"
    );
    ensure!(!project.cues.is_empty(), "Add subtitles before rendering");
    let source = source.canonicalize()?;
    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let filename = destination
        .file_name()
        .context("Choose a video output file")?;
    let destination = parent.canonicalize()?.join(filename);
    ensure!(
        destination
            .canonicalize()
            .unwrap_or_else(|_| destination.clone())
            != source,
        "Choose a different file for the rendered video"
    );
    let muxer = match destination
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("mkv") => "matroska",
        Some("mp4") => "mp4",
        _ => bail!("Use .mkv or .mp4 for video export"),
    };
    let result = render_once(
        project,
        &source,
        &destination,
        muxer,
        settings,
        cancel,
        &mut update,
    );
    if let Err(error) = &result
        && error.is::<HardwareError>()
    {
        crate::debug_log::event("render.cpu_fallback", format_args!("{error}"));
        return render_once(
            project,
            &source,
            &destination,
            muxer,
            Settings {
                use_gpu: false,
                ..settings
            },
            cancel,
            &mut update,
        );
    }
    result
}

fn render_once(
    project: &Project,
    source: &Path,
    destination: &Path,
    muxer: &str,
    settings: Settings,
    cancel: Option<&AtomicBool>,
    update: &mut impl FnMut(Update),
) -> Result<()> {
    check_cancel(cancel)?;
    let parent = destination.parent().context("Find the output directory")?;
    let temp = tempfile::Builder::new()
        .prefix(".etherisub-render-")
        .suffix(if muxer == "mp4" {
            ".partial.mp4"
        } else {
            ".partial.mkv"
        })
        .tempfile_in(parent)?;
    let mut input = format::input(&source)?;
    let mut output = format::output_as(temp.path(), muxer)?;
    let source_video = input
        .streams()
        .best(ff::media::Type::Video)
        .context("The source has no video")?;
    let video_id = source_video.index();
    let input_origin = origin(&input);
    let duration = input.duration().max(0) as f64 / 1_000_000.0;
    let fonts = crate::subtitle_tracks::fonts(&input);
    let mut pipeline = Pipeline::new(
        &source_video,
        &mut output,
        input_origin,
        settings,
        &fonts,
        SubtitleTiming::new(project),
    )?;
    update(Update::Encoder(pipeline.backend));
    let mut copied = vec![None; input.nb_streams() as usize];
    if settings.audio {
        for stream in input
            .streams()
            .filter(|stream| stream.parameters().medium() == ff::media::Type::Audio)
        {
            let index = copy_stream(&mut output, &stream, stream.parameters())?;
            copied[stream.index()] = Some((index, stream.time_base()));
        }
    }
    copy_metadata(&input, &mut output)?;
    let mut mux_options = ff::Dictionary::new();
    if muxer == "mp4" {
        // Keep completed fragments readable if the process stops before finalization.
        mux_options.set("movflags", "hybrid_fragmented+frag_keyframe");
    }
    output
        .write_header_with(mux_options)
        .context("The selected container could not store the source streams")?;
    let bases: Vec<_> = output.streams().map(|stream| stream.time_base()).collect();
    pipeline.output_base = bases[0];
    let mut last_progress = Instant::now();
    while let Some(mut packet) = read_packet(&mut input)? {
        check_cancel(cancel)?;
        let stream = packet.stream();
        if stream == video_id {
            pipeline
                .decoder
                .send_packet(&packet)
                .context("Decode source video")?;
            let time = pipeline.drain(project, &mut output)?;
            if duration > 0.0 && last_progress.elapsed() >= Duration::from_millis(180) {
                update(Update::Progress((time / duration).clamp(0.0, 0.99)));
                last_progress = Instant::now();
            }
        } else if let Some((index, from)) = copied[stream] {
            let to = bases[index];
            write_packet(
                &mut output,
                &mut packet,
                index,
                from,
                to,
                -input_origin.rescale(MICROSECONDS, to),
            )?;
        }
    }
    pipeline.decoder.send_eof()?;
    pipeline.drain(project, &mut output)?;
    ensure!(
        pipeline.last_pts.is_some(),
        "The source video had no decodable frames"
    );
    pipeline
        .encoder
        .send_eof()
        .map_err(|error| pipeline.encoder_failure(error.into()))?;
    pipeline.write_encoded(&mut output)?;
    output.write_trailer()?;
    drop(output);
    temp.as_file().sync_all()?;
    check_cancel(cancel)?;
    temp.persist(destination)
        .with_context(|| format!("Save {}", destination.display()))?;
    update(Update::Progress(1.0));
    Ok(())
}

struct Pipeline {
    decoder: decoder::Video,
    encoder: encoder::video::Encoder,
    backend: Backend,
    renderer: libass::Renderer,
    subtitle_timing: SubtitleTiming,
    input_base: Rational,
    output_base: Rational,
    origin: i64,
    width: u32,
    height: u32,
    quality: usize,
    step: i64,
    last_pts: Option<i64>,
    rgb_scale: Option<scaling::Context>,
    yuv_scale: scaling::Context,
    rgb: frame::Video,
    yuv: frame::Video,
}

struct SubtitleTiming {
    boundaries: Vec<f64>,
    until: f64,
    stable_from: f64,
    animated: bool,
    stable_rendered: bool,
}

impl SubtitleTiming {
    fn new(project: &Project) -> Self {
        let mut boundaries: Vec<_> = project
            .cues
            .iter()
            .flat_map(|cue| [cue.start, cue.end])
            .collect();
        boundaries.sort_unstable_by(f64::total_cmp);
        Self {
            boundaries,
            until: f64::NEG_INFINITY,
            stable_from: f64::NEG_INFINITY,
            animated: false,
            stable_rendered: false,
        }
    }

    fn needs_render(&mut self, project: &Project, time: f64) -> bool {
        if time >= self.until {
            let next = self
                .boundaries
                .partition_point(|&boundary| boundary <= time);
            self.until = self.boundaries.get(next).copied().unwrap_or(f64::INFINITY);
            self.stable_from = if next == 0 {
                f64::NEG_INFINITY
            } else {
                self.boundaries[next - 1] + ASS_TIME_STEP
            };
            self.animated = project
                .cues
                .iter()
                .any(|cue| cue.contains(time) && libass::cue_changes_over_time(cue));
            self.stable_rendered = false;
        }
        // ASS timestamps can be rounded to centiseconds. Sample libass around
        // both edges even while the exact active cue set stays the same.
        let stable = (self.stable_from..self.until - ASS_TIME_STEP).contains(&time);
        let render = self.animated || !stable || !self.stable_rendered;
        self.stable_rendered = stable;
        render
    }
}

impl Pipeline {
    fn new(
        source: &format::stream::Stream<'_>,
        output: &mut format::context::Output,
        origin: i64,
        settings: Settings,
        fonts: &[crate::subtitle_tracks::Font],
        subtitle_timing: SubtitleTiming,
    ) -> Result<Self> {
        let threads = std::thread::available_parallelism().map_or(2, |count| count.get().min(4));
        let mut decoder = codec::context::Context::from_parameters(source.parameters())?;
        decoder.set_threading(codec::threading::Config {
            kind: codec::threading::Type::Frame,
            count: threads,
            ..Default::default()
        });
        let decoder = decoder.decoder().video()?;
        let input_height = decoder.height().max(1);
        let height = settings.height.unwrap_or(input_height).clamp(2, 4320) & !1;
        let width = ((f64::from(decoder.width()) * f64::from(height) / f64::from(input_height))
            .round() as u32)
            .clamp(2, 7680)
            & !1;
        let hardware = settings.use_gpu.then(hardware::vaapi_encoder).flatten();
        let backend = if hardware.is_some() {
            Backend::Vaapi
        } else {
            Backend::Cpu
        };
        let codec = hardware
            .or_else(|| encoder::find(codec::Id::MPEG4))
            .context("MPEG-4 encoder unavailable")?;
        let mut encoder = codec::context::Context::new_with_codec(codec)
            .encoder()
            .video()?;
        encoder.set_width(width);
        encoder.set_height(height);
        encoder.set_aspect_ratio(decoder.aspect_ratio());
        encoder.set_time_base(TIME_BASE);
        let rate = source.avg_frame_rate();
        let fps = f64::from(rate);
        let valid_fps = (0.1..=480.0).contains(&fps);
        encoder.set_frame_rate(valid_fps.then_some(rate));
        encoder.set_gop((if valid_fps { fps } else { 24.0 } * 2.0).round() as u32);
        let global = output
            .format()
            .flags()
            .contains(format::Flags::GLOBAL_HEADER);
        let flags = if global {
            codec::Flags::GLOBAL_HEADER
        } else {
            codec::Flags::empty()
        };
        let quality = usize::from(settings.quality) * ff::ffi::FF_QP2LAMBDA as usize;
        let (encoder, upload_format) = match backend {
            Backend::Cpu => {
                encoder.set_format(Pixel::YUV420P);
                encoder.set_threading(codec::threading::Config {
                    kind: codec::threading::Type::Slice,
                    count: threads,
                    ..Default::default()
                });
                encoder.set_flags(flags | codec::Flags::QSCALE);
                encoder.set_quality(quality);
                (
                    encoder
                        .open_as(codec)
                        .context("Open MPEG-4 video encoder")?,
                    Pixel::YUV420P,
                )
            }
            Backend::Vaapi => {
                encoder.set_format(Pixel::VAAPI);
                encoder.set_flags(flags);
                encoder.set_max_b_frames(0);
                hardware::attach_frames(&mut encoder).map_err(HardwareError)?;
                let mut options = ff::Dictionary::new();
                options.set("rc_mode", "CQP");
                let qp = (16 + 2 * u32::from(settings.quality)).min(51);
                options.set("qp", &qp.to_string());
                (
                    encoder
                        .open_as_with(codec, options)
                        .context("Open VA-API H.264 encoder")
                        .map_err(HardwareError)?,
                    Pixel::NV12,
                )
            }
        };
        let mut stream = output.add_stream(codec)?;
        stream.set_parameters(&encoder);
        stream.set_time_base(TIME_BASE);
        stream.set_metadata(source.metadata().to_owned());
        if valid_fps {
            stream.set_avg_frame_rate(rate);
        }

        let yuv_scale = scaling::Context::get(
            Pixel::BGRA,
            width,
            height,
            upload_format,
            width,
            height,
            scaling::Flags::BILINEAR,
        )?;
        Ok(Self {
            decoder,
            encoder,
            backend,
            renderer: libass::Renderer::new(fonts)?,
            subtitle_timing,
            input_base: source.time_base(),
            output_base: TIME_BASE,
            origin,
            width,
            height,
            quality,
            step: if valid_fps {
                (1_000.0 / fps).round() as i64
            } else {
                42
            },
            last_pts: None,
            rgb_scale: None,
            yuv_scale,
            rgb: frame::Video::empty(),
            yuv: frame::Video::empty(),
        })
    }

    fn drain(&mut self, project: &Project, output: &mut format::context::Output) -> Result<f64> {
        let mut decoded = frame::Video::empty();
        loop {
            match self.decoder.receive_frame(&mut decoded) {
                Ok(()) => self.frame(&decoded, project, output)?,
                Err(ff::Error::Eof) => break,
                Err(ff::Error::Other { errno }) if errno == ff::error::EAGAIN => break,
                Err(error) => return Err(error).context("Read decoded frame"),
            }
        }
        Ok(self.last_pts.unwrap_or(0) as f64 / 1_000.0)
    }

    fn frame(
        &mut self,
        source: &frame::Video,
        project: &Project,
        output: &mut format::context::Output,
    ) -> Result<()> {
        let timestamp = source.timestamp().map_or_else(
            || self.last_pts.map_or(0, |pts| pts + self.step),
            |ts| {
                (ts.rescale(self.input_base, MICROSECONDS) - self.origin)
                    .rescale(MICROSECONDS, TIME_BASE)
            },
        );
        let pts = self
            .last_pts
            .map_or(timestamp.max(0), |last| timestamp.max(last + 1));
        let time = pts as f64 / 1_000.0;
        let source_changed = self.rgb_scale.as_ref().is_none_or(|scaler| {
            let input = scaler.input();
            input.width != source.width()
                || input.height != source.height()
                || input.format != source.format()
        });
        if source_changed {
            self.rgb_scale = Some(scaling::Context::get(
                source.format(),
                source.width(),
                source.height(),
                Pixel::BGRA,
                self.width,
                self.height,
                scaling::Flags::BICUBIC,
            )?);
        }
        self.rgb_scale
            .as_mut()
            .unwrap()
            .run(source, &mut self.rgb)?;
        if self.subtitle_timing.needs_render(project, time) {
            self.renderer.render(
                &libass::snapshot(project, time),
                time,
                (self.width, self.height),
            )?;
        }
        if let Some(overlay) = self.renderer.overlay() {
            let stride = self.rgb.stride(0);
            overlay.blend_onto(self.rgb.data_mut(0), stride);
        }
        self.yuv_scale.run(&self.rgb, &mut self.yuv)?;
        self.yuv.set_pts(Some(pts));
        self.yuv.set_kind(ff::picture::Type::None);
        match self.backend {
            Backend::Cpu => {
                self.yuv.set_quality(self.quality);
                self.encoder.send_frame(&self.yuv)
            }
            Backend::Vaapi => {
                let surface = hardware::upload(&self.encoder, &self.yuv).map_err(HardwareError)?;
                self.encoder.send_frame(&surface)
            }
        }
        .context("Encode video frame")
        .map_err(|error| self.encoder_failure(error))?;
        self.last_pts = Some(pts);
        self.write_encoded(output)
    }

    fn encoder_failure(&self, error: anyhow::Error) -> anyhow::Error {
        match self.backend {
            Backend::Cpu => error,
            Backend::Vaapi => HardwareError(error).into(),
        }
    }

    fn write_encoded(&mut self, output: &mut format::context::Output) -> Result<()> {
        let mut packet = ff::Packet::empty();
        loop {
            match self.encoder.receive_packet(&mut packet) {
                Ok(()) => write_packet(output, &mut packet, 0, TIME_BASE, self.output_base, 0)?,
                Err(ff::Error::Eof) => return Ok(()),
                Err(ff::Error::Other { errno }) if errno == ff::error::EAGAIN => return Ok(()),
                Err(error) => {
                    return Err(self.encoder_failure(
                        anyhow::Error::from(error).context("Read encoded video packet"),
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_reuses_static_overlays_and_renders_every_animated_frame() {
        let mut project = Project::default();
        project.add(1.0, 3.0, "Static");
        project.add(2.0, 4.0, "Animated");
        project.cues[1].layout.effect = "Scroll up;0;360;40".into();
        let mut timeline = SubtitleTiming::new(&project);
        for (time, render) in [
            (0.0, true),
            (0.5, false),
            (1.0, true),
            (1.004, true),
            (1.5, true),
            (1.8, false),
            (1.997, true),
            (2.0, true),
            (2.5, true),
            (3.0, true),
            (3.5, true),
            (4.0, true),
            (4.5, true),
            (4.7, false),
        ] {
            assert_eq!(timeline.needs_render(&project, time), render, "at {time}s");
        }
    }
}
