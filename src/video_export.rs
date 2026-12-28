mod hardware;
mod pixels;

pub use hardware::Backend;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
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
    pub width: Option<u32>,
    pub fps: Option<u32>,
    pub video_track: Option<usize>,
    pub audio_track: Option<usize>,
    pub h264: bool,
    pub subtitles: bool,
    pub height: Option<u32>,
    pub quality: u8,
    pub audio: bool,
    pub use_gpu: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            width: None,
            fps: None,
            video_track: None,
            audio_track: None,
            h264: false,
            subtitles: true,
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
    ensure!(
        !settings.subtitles || !project.cues.is_empty(),
        "Add subtitles before rendering"
    );
    ensure!(
        settings.fps.is_none_or(|v| (1..=120).contains(&v)),
        "Invalid output FPS"
    );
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
    let candidates = if settings.use_gpu {
        hardware::candidates(std::env::consts::OS)
    } else {
        &[]
    };
    for (backend, codec) in candidates
        .iter()
        .copied()
        .filter_map(|backend| backend.codec().map(|codec| (backend, codec)))
    {
        match render_once(
            project,
            &source,
            &destination,
            (backend, codec),
            settings,
            cancel,
            &mut update,
        ) {
            Err(error) if error.is::<HardwareError>() => {
                crate::debug_log::event(
                    "render.encoder_fallback",
                    format_args!("{} {error}", backend.label()),
                );
            }
            result => return result,
        }
    }
    check_cancel(cancel)?;
    let cpu = if settings.h264 {
        Backend::X264
    } else {
        Backend::Cpu
    };
    let software = cpu
        .codec()
        .with_context(|| format!("{} encoder unavailable", cpu.label()))?;
    render_once(
        project,
        &source,
        &destination,
        (cpu, software),
        settings,
        cancel,
        &mut update,
    )
}

fn render_once(
    project: &Project,
    source: &Path,
    destination: &Path,
    selected_encoder: (Backend, ff::Codec),
    settings: Settings,
    cancel: Option<&AtomicBool>,
    update: &mut impl FnMut(Update),
) -> Result<()> {
    check_cancel(cancel)?;
    let parent = destination.parent().context("Find the output directory")?;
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
    let temp = tempfile::Builder::new()
        .prefix(".etherisub-render-")
        .suffix(if muxer == "mp4" {
            ".partial.mp4"
        } else {
            ".partial.mkv"
        })
        .tempfile_in(parent)?;
    let mut input = format::input(source)?;
    let mut output = format::output_as(temp.path(), muxer)?;
    let source_video = match settings.video_track {
        Some(index) => input
            .stream(index)
            .filter(|s| s.parameters().medium() == ff::media::Type::Video),
        None => crate::media::video_stream(&input),
    }
    .context("Missing source video stream")?;
    let mut project =
        crate::formats::for_video_canvas(project, crate::media::video_size(&source_video));
    if !settings.subtitles {
        project.to_mut().cues.clear();
    }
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
        SubtitleTiming::new(&project),
        selected_encoder,
    )?;
    update(Update::Encoder(pipeline.backend));
    let mut copied = vec![None; input.nb_streams() as usize];
    if settings.audio {
        for stream in input.streams().filter(|stream| {
            stream.parameters().medium() == ff::media::Type::Audio
                && settings
                    .audio_track
                    .is_none_or(|index| index == stream.index())
        }) {
            let index = copy_stream(&mut output, &stream, stream.parameters())?;
            copied[stream.index()] = Some((index, stream.time_base()));
        }
    }
    ensure!(
        !settings.audio || settings.audio_track.is_none() || copied.iter().any(Option::is_some),
        "Missing audio stream"
    );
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
            let time = pipeline.drain(&project, &mut output, cancel)?;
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
    pipeline.drain(&project, &mut output, cancel)?;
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
    output_fps: Option<u32>,
    output_frame: u64,
    pending: Option<(frame::Video, i64)>,
    last_pts: Option<i64>,
    frames: pixels::Frames,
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
        (backend, codec): (Backend, ff::Codec),
    ) -> Result<Self> {
        let mut threading = crate::media::video_threading();
        let mut decoder = codec::context::Context::from_parameters(source.parameters())?;
        threading.kind = codec::threading::Type::Frame;
        decoder.set_threading(threading);
        let decoder = decoder.decoder().video()?;
        let input_height = decoder.height().max(1);
        let height = settings
            .height
            .unwrap_or_else(|| {
                settings.width.map_or(input_height, |w| {
                    (f64::from(input_height) * f64::from(w) / f64::from(decoder.width().max(1)))
                        .round() as u32
                })
            })
            .clamp(2, 4320)
            & !1;
        let width = settings
            .width
            .unwrap_or_else(|| {
                (f64::from(decoder.width()) * f64::from(height) / f64::from(input_height)).round()
                    as u32
            })
            .clamp(2, 7680)
            & !1;
        let mut encoder = codec::context::Context::new_with_codec(codec)
            .encoder()
            .video()?;
        encoder.set_width(width);
        encoder.set_height(height);
        let frames = pixels::Frames::new(
            &decoder,
            &mut encoder,
            width,
            height,
            backend.input_format(),
        );
        encoder.set_aspect_ratio(decoder.aspect_ratio());
        encoder.set_time_base(TIME_BASE);
        let source_rate = source.avg_frame_rate();
        let rate = settings
            .fps
            .map_or(source_rate, |fps| Rational(fps as i32, 1));
        let fps = f64::from(rate);
        let valid_fps = (0.1..=480.0).contains(&fps);
        encoder.set_frame_rate(valid_fps.then_some(rate));
        let fps = if valid_fps { fps } else { 24.0 };
        if !valid_fps && backend != Backend::Cpu {
            encoder.set_frame_rate(Some(Rational(24, 1)));
        }
        encoder.set_gop((fps * 2.0).round() as u32);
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
        let encoder = if backend == Backend::X264 {
            encoder.set_format(backend.input_format());
            encoder.set_flags(flags);
            let mut opts = ff::Dictionary::new();
            opts.set("preset", "veryfast");
            opts.set("crf", &(12 + settings.quality * 2).min(51).to_string());
            encoder
                .open_as_with(codec, opts)
                .context("Open H.264 encoder")?
        } else if backend == Backend::Cpu {
            encoder.set_format(backend.input_format());
            threading.kind = codec::threading::Type::Slice;
            encoder.set_threading(threading);
            encoder.set_flags(flags | codec::Flags::QSCALE);
            encoder.set_quality(quality);
            encoder
                .open_as(codec)
                .context("Open MPEG-4 video encoder")?
        } else {
            encoder.set_flags(flags);
            hardware::open(backend, encoder, codec, settings.quality, fps).map_err(HardwareError)?
        };
        let mut stream = output.add_stream(codec)?;
        stream.set_parameters(&encoder);
        stream.set_time_base(TIME_BASE);
        stream.set_metadata(source.metadata().to_owned());
        if valid_fps {
            stream.set_avg_frame_rate(rate);
        }

        Ok(Self {
            decoder,
            encoder,
            backend,
            renderer: libass::Renderer::for_export(fonts)?,
            subtitle_timing,
            input_base: source.time_base(),
            output_base: TIME_BASE,
            origin,
            width,
            height,
            quality,
            step: if (0.1..=480.).contains(&f64::from(source_rate)) {
                (1000. / f64::from(source_rate)).round() as i64
            } else {
                (1000. / fps).round() as i64
            },
            output_fps: settings.fps,
            output_frame: 0,
            pending: None,
            last_pts: None,
            frames,
        })
    }

    fn drain(
        &mut self,
        project: &Project,
        output: &mut format::context::Output,
        cancel: Option<&AtomicBool>,
    ) -> Result<f64> {
        loop {
            let mut decoded = frame::Video::empty();
            match self.decoder.receive_frame(&mut decoded) {
                Ok(()) => {
                    let previous = self.pending.as_ref().map(|(_, pts)| *pts).or(self.last_pts);
                    let timestamp = decoded.timestamp().map_or_else(
                        || previous.map_or(0, |t| t + self.step),
                        |ts| {
                            (ts.rescale(self.input_base, MICROSECONDS) - self.origin)
                                .rescale(MICROSECONDS, TIME_BASE)
                        },
                    );
                    let pts = previous.map_or(timestamp.max(0), |last| timestamp.max(last + 1));
                    if self.output_fps.is_some() {
                        self.flush_pending(pts, project, output, cancel)?;
                        self.pending = Some((decoded, pts));
                    } else {
                        self.frame(&decoded, pts, project, output)?;
                    }
                }
                Err(ff::Error::Eof) => {
                    if let Some((_, pts)) = &self.pending {
                        self.flush_pending(*pts + self.step, project, output, cancel)?;
                    }
                    break;
                }
                Err(ff::Error::Other { errno }) if errno == ff::error::EAGAIN => break,
                Err(error) => return Err(error).context("Read decoded frame"),
            }
        }
        Ok(self.last_pts.unwrap_or(0) as f64 / 1_000.0)
    }

    // Sample the frame covering each output timestamp. Integer frame counts
    // prevent rounding drift and keep animated subtitles on the output clock.
    fn flush_pending(
        &mut self,
        end: i64,
        project: &Project,
        output: &mut format::context::Output,
        cancel: Option<&AtomicBool>,
    ) -> Result<()> {
        if let (Some((source, start)), Some(fps)) = (self.pending.take(), self.output_fps) {
            if self.last_pts.is_none() {
                self.output_frame = (start as u64 * u64::from(fps)).div_ceil(1000);
            }
            loop {
                let pts = ((self.output_frame * 1000 + u64::from(fps) / 2) / u64::from(fps)) as i64;
                if pts >= end {
                    break;
                }
                check_cancel(cancel)?;
                self.frame(&source, pts, project, output)?;
                self.output_frame += 1;
            }
        }
        Ok(())
    }

    fn frame(
        &mut self,
        source: &frame::Video,
        pts: i64,
        project: &Project,
        output: &mut format::context::Output,
    ) -> Result<()> {
        let time = pts as f64 / 1_000.0;
        let matrix_changed = self
            .renderer
            .set_video_matrix(crate::media::subtitle_video_matrix(
                source.color_space(),
                source.color_range(),
            ));
        let overlay_changed = if self.subtitle_timing.needs_render(project, time) || matrix_changed
        {
            self.renderer.render(
                &libass::snapshot(project, time),
                time,
                (self.width, self.height),
            )?
        } else {
            false
        };
        let frame = self
            .frames
            .convert(source, self.renderer.overlay(), overlay_changed)?;
        frame.set_pts(Some(pts));
        frame.set_kind(ff::picture::Type::None);
        match self.backend {
            Backend::Cpu | Backend::X264 => {
                frame.set_quality(self.quality);
                self.encoder.send_frame(frame)
            }
            Backend::Vaapi => {
                let surface = hardware::upload(&self.encoder, frame).map_err(HardwareError)?;
                self.encoder.send_frame(&surface)
            }
            Backend::VideoToolbox | Backend::MediaFoundation | Backend::Nvenc => {
                self.encoder.send_frame(frame)
            }
        }
        .context("Encode video frame")
        .map_err(|error| self.encoder_failure(error))?;
        self.last_pts = Some(pts);
        self.write_encoded(output)
    }

    fn encoder_failure(&self, error: anyhow::Error) -> anyhow::Error {
        match self.backend {
            Backend::Cpu | Backend::X264 => error,
            _ => HardwareError(error).into(),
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
        let track = project.cues[1].track_mut(crate::model::Property::Y);
        track.set_key(0., crate::model::Value::Scalar(1.));
        track.set_key(2., crate::model::Value::Scalar(0.));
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
