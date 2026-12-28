use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use ff::format::{Pixel, Sample, sample::Type};
use ff::media::Type as Medium;
use ff::software::{resampling, scaling};
use ffmpeg_next as ff;
use gpui::RenderImage;

mod frame_index;
mod peaks;
mod preview_scale;
use peaks::PeakEnvelope;

pub(crate) fn subtitle_video_matrix(
    space: ff::color::Space,
    range: ff::color::Range,
) -> Option<crate::model::formatting::ColorMatrix> {
    use crate::model::formatting::ColorMatrix::*;
    use ff::color::Space::*;
    let full = range == ff::color::Range::JPEG;
    Some(match space {
        RGB => Identity,
        BT709 => {
            if full {
                Bt709Full
            } else {
                Bt709Limited
            }
        }
        BT470BG | SMPTE170M => {
            if full {
                Bt601Full
            } else {
                Bt601Limited
            }
        }
        SMPTE240M => {
            if full {
                Smpte240mFull
            } else {
                Smpte240mLimited
            }
        }
        FCC => {
            if full {
                FccFull
            } else {
                FccLimited
            }
        }
        _ => return None,
    })
}

#[derive(Clone, Debug)]
pub struct Info {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration: f64,
    pub video: bool,
    pub audio: bool,
    pub selected_video: Option<usize>,
    pub video_tracks: Vec<(usize, [u32; 2])>,
    pub selected_audio: Option<usize>,
    pub audio_tracks: Vec<crate::subtitle_tracks::AudioTrack>,
    pub subtitles: Vec<crate::subtitle_tracks::Track>,
    pub fonts: Vec<crate::subtitle_tracks::Font>,
    pub color_matrix: Option<crate::model::formatting::ColorMatrix>,
}

impl Info {
    pub fn waveform_key(&self) -> Option<(usize, f64)> {
        self.selected_audio.map(|track| (track, self.duration))
    }
}

#[derive(Debug)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

#[derive(Clone, Copy)]
pub struct FrameTiming {
    pub start: f64,
    end: f64,
}

impl FrameTiming {
    pub fn contains(self, time: f64) -> bool {
        self.start <= time + FRAME_TIME_EPSILON && time + FRAME_TIME_EPSILON < self.end
    }
}
#[derive(Clone, Default)]
pub struct Waveform {
    pub peaks: Arc<PeakEnvelope>,
    pub bins_per_second: f64,
    pub spectrum: Arc<Vec<[u8; 32]>>,
    pub spectrum_per_second: f64,
    pub complete: bool,
}

pub struct PreviewFrame {
    pub image: Arc<RenderImage>,
    pub timing: FrameTiming,
}

pub enum Event {
    Opened(Info),
    FrameGrid(Option<crate::model::FrameGrid>),
    Frame {
        epoch: u64,
        current: PreviewFrame,
        upcoming: Vec<PreviewFrame>,
        step_time: Option<f64>,
    },
    Waveform(Waveform),
    Warning(String),
    Failed(String),
}

#[derive(Clone, Copy, Default)]
pub enum Seek {
    #[default]
    Continue,
    Position,
    CueStart,
}

impl Seek {
    pub fn explicit(self) -> bool {
        !matches!(self, Self::Continue)
    }
}

#[derive(Clone, Copy, Default)]
struct Request {
    sequence: u64,
    epoch: u64,
    play_run: u64,
    audio_epoch: u64,
    audio_offset_ms: i32,
    time: f64,
    playing: bool,
    frame_step: Option<i32>,
    seek: Seek,
}

impl Request {
    fn audio_time(self) -> f64 {
        // A negative cursor gives a delayed track silence before its first sample.
        self.time - f64::from(self.audio_offset_ms) / 1000.
    }
}

#[derive(Default)]
struct Control {
    request: Mutex<Request>,
    wake: Condvar,
    stopped: AtomicBool,
    audio_reconnecting: AtomicBool,
}

impl Control {
    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }
}

pub struct Media {
    control: Arc<Control>,
    frame: Arc<Mutex<Option<Event>>>,
    events: mpsc::Receiver<Event>,
    audio: Arc<Mutex<AudioBuffer>>,
}

impl Media {
    pub fn open(
        path: PathBuf,
        selected_audio: Option<usize>,
        selected_video: Option<usize>,
        index_frames: bool,
        cached_waveform: Option<(usize, f64)>,
    ) -> Self {
        let control = Arc::new(Control::default());
        let audio = Arc::new(Mutex::new(AudioBuffer::default()));
        let (send, events) = mpsc::channel();
        let frame = Arc::new(Mutex::new(None));
        let target_frame = frame.clone();
        let worker_control = Arc::clone(&control);
        let worker_audio = Arc::clone(&audio);
        thread::spawn(move || {
            let result = (|| -> Result<()> {
                let mut reader = Input::open_selected(&path, selected_video)?;
                let mut info = reader.info.clone();
                if crate::subtitle_tracks::Container::from_path(&path).is_some() {
                    info.subtitles = crate::subtitle_tracks::inspect(&reader.container);
                    info.fonts = crate::subtitle_tracks::fonts(&reader.container);
                }
                info.audio_tracks = crate::subtitle_tracks::audio_tracks(&reader.container);
                let audio = selected_audio
                    .filter(|index| info.audio_tracks.iter().any(|track| track.index == *index))
                    .or(info.selected_audio);
                info.selected_audio = audio;
                if let Some(index) = audio {
                    if info.waveform_key() != cached_waveform {
                        let wave_path = path.clone();
                        let wave_control = Arc::clone(&worker_control);
                        let wave_events = send.clone();
                        let duration = info.duration;
                        thread::spawn(move || {
                            if let Err(error) =
                                waveform(&wave_path, index, duration, &wave_control, &wave_events)
                            {
                                let _ = wave_events
                                    .send(Event::Warning(format!("Waveform unavailable: {error}")));
                            }
                        });
                    }
                    let audio_control = Arc::clone(&worker_control);
                    let audio_events = send.clone();
                    let audio_path = path.clone();
                    thread::spawn(move || {
                        audio_worker(
                            &audio_path,
                            index,
                            &audio_control,
                            &worker_audio,
                            &audio_events,
                        );
                    });
                }
                let video = info.video;
                let _ = send.send(Event::Opened(info));
                if video && index_frames {
                    let index_path = path.clone();
                    let index_control = worker_control.clone();
                    let indexed = send.clone();
                    thread::spawn(move || {
                        let frames =
                            match frame_index::read(&index_path, &index_control, selected_video) {
                                Ok(frames) => {
                                    Some(frames).filter(|frames| !frames.starts().is_empty())
                                }
                                Err(error) => {
                                    crate::debug_log::event(
                                        "media.frame_index",
                                        format_args!("{error:#}"),
                                    );
                                    None
                                }
                            };
                        let _ = indexed.send(Event::FrameGrid(frames));
                    });
                }
                if video {
                    reader.video_loop(&worker_control, &target_frame)?;
                }
                Ok(())
            })();
            if let Err(error) = result {
                let _ = send.send(Event::Failed(format!("{error:#}")));
            }
        });
        Self {
            control,
            events,
            frame,
            audio,
        }
    }

    pub fn set_speed(&self, speed: f64) {
        self.audio.lock().unwrap().speed = Some(speed);
    }

    pub fn request(&self, time: f64, playing: bool, seek: Seek) -> u64 {
        let mut request = self.control.request.lock().unwrap();
        request.sequence += 1;
        request.time = time;
        if seek.explicit() || request.playing != playing {
            request.epoch += 1;
            if let Ok(mut audio) = self.audio.lock() {
                request.audio_epoch += 1;
                audio.reset(request.audio_epoch, request.audio_time(), playing);
            }
        }
        if playing && !request.playing {
            request.play_run += 1;
        }
        if !playing && request.playing {
            self.control
                .audio_reconnecting
                .store(false, Ordering::Relaxed);
        }
        request.playing = playing;
        request.frame_step = None;
        request.seek = seek;
        self.control.wake.notify_all();
        request.epoch
    }

    /// Reposition only the audio decoder. Frequent adjustments must not
    /// invalidate video frames or restart the playback clock.
    pub fn preview_audio_offset(&self, ms: i32) {
        let mut request = self.control.request.lock().unwrap();
        if request.audio_offset_ms == ms {
            return;
        }
        request.audio_offset_ms = ms;
        let mut audio = self.audio.lock().unwrap();
        if !audio.reposition(request.audio_time()) {
            request.audio_epoch += 1;
            audio.reset(request.audio_epoch, request.audio_time(), request.playing);
            self.control.wake.notify_all();
        }
    }

    pub fn step_video(&self, forward: bool) -> u64 {
        let mut request = self.control.request.lock().unwrap();
        request.sequence += 1;
        request.epoch += 1;
        let delta = if forward { 1 } else { -1 };
        request.frame_step = Some(request.frame_step.unwrap_or(0).saturating_add(delta));
        request.seek = Seek::Position;
        request.playing = false;
        if let Ok(mut audio) = self.audio.lock() {
            request.audio_epoch += 1;
            audio.reset(request.audio_epoch, request.audio_time(), false);
        }
        self.control.wake.notify_all();
        request.epoch
    }

    pub fn poll(&self) -> impl Iterator<Item = Event> + '_ {
        self.events
            .try_iter()
            .chain(self.frame.lock().unwrap().take())
    }

    pub fn audio_reconnecting(&self) -> bool {
        self.control.audio_reconnecting.load(Ordering::Relaxed)
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        let _guard = self.control.request.lock().unwrap();
        self.control.stopped.store(true, Ordering::Relaxed);
        self.control.wake.notify_all();
    }
}

struct Input {
    container: ff::format::context::Input,
    info: Info,
    origin: f64,
}

pub(crate) fn video_stream(
    input: &ff::format::context::Input,
) -> Option<ff::format::stream::Stream<'_>> {
    input.streams().best(Medium::Video).filter(|stream| {
        !stream
            .disposition()
            .contains(ff::format::stream::Disposition::ATTACHED_PIC)
    })
}

pub(crate) fn video_size(stream: &ff::format::stream::Stream<'_>) -> [u32; 2] {
    let parameters = stream.parameters();
    // SAFETY: parameters owns the stream parameter reference for this scope.
    let (width, height) = unsafe { ((*parameters.as_ptr()).width, (*parameters.as_ptr()).height) };
    [width.max(1) as u32, height.max(1) as u32]
}

fn video_fps(stream: &ff::format::stream::Stream<'_>) -> f64 {
    let average = f64::from(stream.avg_frame_rate());
    let nominal = f64::from(stream.rate());
    let fps = if (0.01..=480.0).contains(&nominal)
        && (!(0.01..=480.0).contains(&average) || (nominal / average - 1.0).abs() < 0.1)
    {
        nominal
    } else {
        average
    };
    if (0.01..=480.0).contains(&fps) {
        fps
    } else {
        24.0
    }
}

pub(crate) fn probe_video_size(path: &Path) -> Result<Option<[u32; 2]>> {
    Ok(probe_video(path)?.map(|(size, _)| size))
}

pub(crate) fn probe_video(path: &Path) -> Result<Option<([u32; 2], f64)>> {
    ff::init()?;
    let input = ff::format::input(path).with_context(|| format!("Open {}", path.display()))?;
    Ok(video_stream(&input).map(|stream| (video_size(&stream), video_fps(&stream))))
}

pub(crate) fn probe_media(path: &Path) -> Result<Info> {
    Ok(Input::open(path)?.info)
}

impl Input {
    fn open(path: &Path) -> Result<Self> {
        Self::open_selected(path, None)
    }
    fn open_selected(path: &Path, selected: Option<usize>) -> Result<Self> {
        ff::init()?;
        let container =
            ff::format::input(path).with_context(|| format!("Open {}", path.display()))?;
        // SAFETY: The input is open and owns this AVFormatContext.
        let start = unsafe { (*container.as_ptr()).start_time };
        let origin = if start == ff::ffi::AV_NOPTS_VALUE {
            0.0
        } else {
            start as f64 / 1_000_000.0
        };
        let duration = container.duration().max(0) as f64 / 1_000_000.0;
        let video_tracks = container
            .streams()
            .filter(|s| {
                s.parameters().medium() == Medium::Video
                    && !s
                        .disposition()
                        .contains(ff::format::stream::Disposition::ATTACHED_PIC)
            })
            .map(|s| (s.index(), video_size(&s)))
            .collect::<Vec<_>>();
        let video = selected
            .filter(|i| video_tracks.iter().any(|(index, _)| index == i))
            .and_then(|i| container.stream(i))
            .or_else(|| video_stream(&container));
        let selected_audio = container
            .streams()
            .best(Medium::Audio)
            .map(|stream| stream.index());
        let audio = selected_audio.is_some();
        ensure!(
            video.is_some() || audio,
            "The file has no video or audio stream"
        );
        let (width, height, fps) = if let Some(stream) = video.as_ref() {
            let [width, height] = video_size(stream);
            (width, height, video_fps(stream))
        } else {
            (1920, 1080, 24.0)
        };
        let color_matrix = video.as_ref().and_then(|stream| {
            let parameters = stream.parameters();
            // SAFETY: the stream parameters are live and expose decoded color metadata.
            let (space, range) = unsafe {
                let parameters = &*parameters.as_ptr();
                (parameters.color_space, parameters.color_range)
            };
            subtitle_video_matrix(space.into(), range.into())
        });
        let info = Info {
            width,
            height,
            fps,
            duration,
            video: video.is_some(),
            selected_video: video.as_ref().map(|stream| stream.index()),
            video_tracks,
            audio,
            selected_audio,
            audio_tracks: Vec::new(),
            subtitles: Vec::new(),
            fonts: Vec::new(),
            color_matrix,
        };
        Ok(Self {
            container,
            info,
            origin,
        })
    }

    fn seek(&mut self, time: f64) -> Result<()> {
        let timestamp = ((time + self.origin) * 1_000_000.0).round() as i64;
        self.container.seek(timestamp, ..timestamp)?;
        Ok(())
    }

    fn seek_video(&mut self, index: usize, time: f64) -> Result<()> {
        let stream = self
            .container
            .stream(index)
            .context("Find preview video stream")?;
        let time_base = f64::from(stream.time_base());
        let timestamp =
            (((time + self.origin) / time_base).floor() as i64).max(stream.start_time());
        // SAFETY: The input and the selected stream are live. The timestamps
        // use this stream's time base and seeking is confined to its keyframes.
        let result = unsafe {
            ff::ffi::avformat_seek_file(
                self.container.as_mut_ptr(),
                index
                    .try_into()
                    .context("Video stream index is out of range")?,
                i64::MIN,
                timestamp,
                timestamp,
                0,
            )
        };
        if result < 0 {
            return Err(ff::Error::from(result)).context("Seek preview video stream");
        }
        Ok(())
    }

    fn video_loop(&mut self, control: &Control, target_frame: &Mutex<Option<Event>>) -> Result<()> {
        let mut reader = VideoReader::open(self, true)?;
        let mut frames = VideoFrames::default();
        let mut sequence = u64::MAX;
        let mut published = None;
        let mut converter = VideoConverter::default();
        while !control.stopped() {
            let request = *control.request.lock().unwrap();
            if sequence == request.sequence {
                let lock = control.request.lock().unwrap();
                if sequence == lock.sequence && !control.stopped() {
                    drop(
                        control
                            .wake
                            .wait_timeout(lock, Duration::from_millis(12))
                            .unwrap(),
                    );
                }
                continue;
            }
            sequence = request.sequence;
            let time = if reader.input.info.duration > 0.0 {
                request
                    .time
                    .min((reader.input.info.duration - 0.000_001).max(0.0))
            } else {
                request.time
            };
            let current =
                || !control.stopped() && control.request.lock().unwrap().epoch == request.epoch;
            // Repeated steps can change the target while decoding the same
            // stretch of video. Keep those frames for the newer request.
            let useful = || {
                if control.stopped() {
                    return false;
                }
                let latest = control.request.lock().unwrap();
                latest.epoch == request.epoch
                    || (request.frame_step.is_some()
                        && latest.frame_step.is_some()
                        && latest.time == request.time)
            };
            let result = (|| {
                reader.position(&mut frames, time, request, useful)?;
                let Some(frame) = frames.active.as_mut().filter(|_| current()) else {
                    return Ok(None);
                };
                let pts = frame.pts;
                let identity = (request.epoch, pts);
                if published == Some(identity) {
                    return Ok(None);
                }
                let resolved_time = (request.frame_step.is_some()
                    || matches!(request.seek, Seek::CueStart))
                .then_some(pts.max(0.0));
                let start = pts.max(0.0);
                let end = frames.next.front().map_or(f64::INFINITY, |frame| frame.pts);
                let current_frame = frame.preview(start, end, &mut converter)?;
                let mut upcoming = Vec::new();
                if request.playing {
                    for index in 0..frames.next.len() {
                        let end = match frames.next.get(index + 1) {
                            Some(following) => following.pts,
                            None if reader.eof => f64::INFINITY,
                            None => break,
                        };
                        let frame = &mut frames.next[index];
                        upcoming.push(frame.preview(frame.pts, end, &mut converter)?);
                    }
                }
                Ok(Some((identity, current_frame, upcoming, resolved_time)))
            })();
            let (identity, current, upcoming, step_time) = match result {
                Ok(Some(frame)) => frame,
                Ok(None) => continue,
                Err(error) if reader.hardware.is_none() => return Err(error),
                Err(_) => {
                    frames = VideoFrames::default();
                    reader = VideoReader::open(reader.input, false)?;
                    reader.seek(time)?;
                    sequence = u64::MAX;
                    continue;
                }
            };
            let mut latest = control.request.lock().unwrap();
            if latest.epoch != request.epoch {
                continue;
            }
            if let Some(time) = step_time {
                latest.frame_step = None;
                latest.time = time;
            }
            let previous = target_frame.lock().unwrap().replace(Event::Frame {
                epoch: request.epoch,
                current,
                upcoming,
                step_time,
            });
            drop(latest);
            drop(previous);
            published = Some(identity);
        }
        Ok(())
    }
}

struct VideoFrame {
    pts: f64,
    decoded: Option<ff::frame::Video>,
    image: Option<Arc<RenderImage>>,
}

impl VideoFrame {
    fn preview(
        &mut self,
        start: f64,
        end: f64,
        converter: &mut VideoConverter,
    ) -> Result<PreviewFrame> {
        let image = if let Some(image) = &self.image {
            image.clone()
        } else {
            let decoded = self
                .decoded
                .take()
                .context("Missing decoded preview frame")?;
            let picture = converter.convert(&decoded)?;
            let buffer = image::RgbaImage::from_raw(picture.width, picture.height, picture.bgra)
                .context("Invalid decoded preview picture")?;
            let image = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
            self.image = Some(image.clone());
            image
        };
        Ok(PreviewFrame {
            image,
            timing: FrameTiming { start, end },
        })
    }
}

const FRAME_TIME_EPSILON: f64 = 0.000_001;
const MAX_PREVIEW_LOOKAHEAD: usize = 10;
const MAX_PREVIEW_HISTORY: usize = 8;

#[derive(Default)]
struct VideoFrames {
    previous: VecDeque<VideoFrame>,
    active: Option<VideoFrame>,
    next: VecDeque<VideoFrame>,
}

impl VideoFrames {
    fn advance(&mut self, frame: VideoFrame) {
        let pts = frame.pts;
        if let Some(old) = self.active.replace(frame) {
            if old.pts + FRAME_TIME_EPSILON < pts {
                if self.previous.len() == MAX_PREVIEW_HISTORY {
                    self.previous.pop_front();
                }
                self.previous.push_back(old);
            } else if pts + FRAME_TIME_EPSILON < old.pts {
                self.previous.clear();
            }
        }
    }

    fn rewind(&mut self, count: usize) {
        for _ in 0..count {
            let earlier = self.previous.pop_back().expect("enough buffered frames");
            let later = self
                .active
                .replace(earlier)
                .expect("current buffered frame");
            self.next.push_front(later);
        }
    }
}

struct VideoReader<'a> {
    index: usize,
    time_base: f64,
    decoder: ff::decoder::Video,
    hardware: Option<Box<ff::ffi::AVPixelFormat>>,
    input: &'a mut Input,
    eof: bool,
    next_pts: f64,
}

pub(crate) fn video_threading() -> ff::codec::threading::Config {
    ff::codec::threading::Config {
        count: thread::available_parallelism().map_or(2, |count| count.get().min(4)),
        ..Default::default()
    }
}

impl<'a> VideoReader<'a> {
    fn open(input: &'a mut Input, prefer_hardware: bool) -> Result<Self> {
        let stream = input
            .container
            .stream(input.info.selected_video.context("No video stream")?)
            .context("No video stream")?;
        let (index, time_base) = (stream.index(), f64::from(stream.time_base()));
        let mut context = ff::codec::context::Context::from_parameters(stream.parameters())?;
        context.set_threading(video_threading());
        let hardware = prefer_hardware
            .then(|| attach_hardware(&mut context))
            .flatten();
        if hardware.is_some() {
            // SAFETY: The unopened decoder has to accommodate both bounded
            // preview queues, the current frame and one frame for its end time.
            unsafe {
                (*context.as_mut_ptr()).extra_hw_frames =
                    (MAX_PREVIEW_LOOKAHEAD + MAX_PREVIEW_HISTORY + 2) as i32;
            }
        }
        let decoder = match context.decoder().video() {
            Ok(decoder) => decoder,
            Err(_) if hardware.is_some() => return Self::open(input, false),
            Err(error) => return Err(error.into()),
        };
        Ok(Self {
            index,
            time_base,
            decoder,
            hardware,
            input,
            eof: false,
            next_pts: 0.0,
        })
    }

    fn seek(&mut self, time: f64) -> Result<()> {
        self.input.seek_video(self.index, time)?;
        self.decoder.flush();
        self.eof = false;
        self.next_pts = time;
        Ok(())
    }

    fn position(
        &mut self,
        frames: &mut VideoFrames,
        time: f64,
        request: Request,
        current: impl Fn() -> bool,
    ) -> Result<()> {
        if frames
            .active
            .as_ref()
            .is_some_and(|frame| time + FRAME_TIME_EPSILON < frame.pts)
            && let Some(i) = frames
                .previous
                .iter()
                .rposition(|frame| frame.pts <= time + FRAME_TIME_EPSILON)
        {
            frames.rewind(frames.previous.len() - i);
        }
        if frames
            .active
            .as_ref()
            .is_some_and(|frame| time + FRAME_TIME_EPSILON < frame.pts || time > frame.pts + 0.75)
            || (frames.active.is_none() && time > 0.75)
        {
            *frames = VideoFrames::default();
            self.seek(time)?;
        }
        self.advance_to(frames, time, &current)?;
        let step = request.frame_step.unwrap_or_else(|| {
            i32::from(
                matches!(request.seek, Seek::CueStart)
                    && frames
                        .active
                        .as_ref()
                        .is_some_and(|frame| frame.pts + FRAME_TIME_EPSILON < time),
            )
        });
        if step < 0
            && current()
            && let Some(frame) = frames.active.as_ref()
            && frame.pts > 0.0
        {
            let count = step.unsigned_abs() as usize;
            if count <= frames.previous.len() {
                frames.rewind(count);
            } else if count <= MAX_PREVIEW_HISTORY {
                self.buffer_previous(frames, frame.pts, count, &current)?;
            } else {
                let time = frame.pts;
                *frames = VideoFrames::default();
                let before = self.previous_frame_time(time, count, &current)?;
                if !current() {
                    return Ok(());
                }
                self.seek(before)?;
                self.advance_to(frames, before, &current)?;
            }
        }
        let steps = if frames
            .active
            .as_ref()
            .is_some_and(|frame| frame.pts > time + FRAME_TIME_EPSILON)
        {
            step.saturating_sub(1)
        } else {
            step
        };
        'frames: for _ in 0..steps {
            while current() {
                let following = match frames.next.pop_front() {
                    Some(frame) => Some(frame),
                    None => self.next()?,
                };
                let Some(frame) = following else {
                    break 'frames;
                };
                if frames
                    .active
                    .as_ref()
                    .is_none_or(|current| frame.pts > current.pts + FRAME_TIME_EPSILON)
                {
                    frames.advance(frame);
                    break;
                }
            }
        }
        // Cover several late UI ticks without keeping an unbounded decoded queue.
        // The extra decoded frame supplies the end timestamp of the last preview.
        let ahead = if request.playing {
            ((self.input.info.fps / 3.0).ceil() as usize).clamp(2, MAX_PREVIEW_LOOKAHEAD) + 1
        } else {
            1
        };
        while frames.next.len() < ahead && current() {
            let Some(frame) = self.next()? else { break };
            frames.next.push_back(frame);
        }
        Ok(())
    }

    fn advance_to(
        &mut self,
        frames: &mut VideoFrames,
        time: f64,
        current: &impl Fn() -> bool,
    ) -> Result<()> {
        while current() {
            if frames.next.is_empty() {
                let Some(frame) = self.next()? else { break };
                frames.next.push_back(frame);
            }
            if frames.next.front().is_some_and(|frame| {
                frames.active.is_none() || frame.pts <= time + FRAME_TIME_EPSILON
            }) {
                let frame = frames.next.pop_front().unwrap();
                frames.advance(frame);
            } else {
                break;
            }
        }
        Ok(())
    }

    fn buffer_previous(
        &mut self,
        frames: &mut VideoFrames,
        time: f64,
        count: usize,
        current: &impl Fn() -> bool,
    ) -> Result<()> {
        let mut window = 0.75;
        loop {
            let start = (time - window).max(0.0);
            *frames = VideoFrames::default();
            self.seek(start)?;
            while current()
                && let Some(frame) = self.next()?
            {
                if frame.pts >= time - FRAME_TIME_EPSILON {
                    frames.next.push_back(frame);
                    break;
                }
                frames.advance(frame);
            }
            if !current() {
                return Ok(());
            }
            let earlier = frames.previous.len() + usize::from(frames.active.is_some());
            if earlier >= count || start == 0.0 {
                if frames.active.is_none() {
                    frames.active = frames.next.pop_front();
                } else {
                    // The last frame before time already accounts for one step.
                    frames.rewind(count.saturating_sub(1).min(frames.previous.len()));
                }
                return Ok(());
            }
            window *= 2.0;
        }
    }

    fn previous_frame_time(
        &mut self,
        time: f64,
        steps: usize,
        current: &impl Fn() -> bool,
    ) -> Result<f64> {
        let mut window = 0.75;
        let mut earlier = VecDeque::new();
        loop {
            let start = (time - window).max(0.0);
            self.seek(start)?;
            earlier.clear();
            while current()
                && let Some(frame) = self.next()?
            {
                let pts = frame.pts;
                if pts >= time - FRAME_TIME_EPSILON {
                    break;
                }
                if earlier
                    .back()
                    .is_some_and(|previous: &f64| pts <= *previous + FRAME_TIME_EPSILON)
                {
                    continue;
                }
                if earlier.len() == steps {
                    earlier.pop_front();
                }
                earlier.push_back(pts);
            }
            if !current() || earlier.len() == steps || start == 0.0 {
                return Ok(earlier.front().copied().unwrap_or(time).max(0.0));
            }
            window *= 2.0;
        }
    }

    fn next(&mut self) -> Result<Option<VideoFrame>> {
        loop {
            let mut frame = ff::frame::Video::empty();
            match self.decoder.receive_frame(&mut frame) {
                Ok(()) => {
                    let pts = frame.timestamp().map_or(self.next_pts, |pts| {
                        pts as f64 * self.time_base - self.input.origin
                    });
                    self.next_pts = pts + 1.0 / self.input.info.fps;
                    return Ok(Some(VideoFrame {
                        pts,
                        decoded: Some(frame),
                        image: None,
                    }));
                }
                Err(ff::Error::Eof) => return Ok(None),
                Err(ff::Error::Other { errno }) if errno == ff::error::EAGAIN => {}
                Err(error) => return Err(error.into()),
            }
            if self.eof {
                return Ok(None);
            }
            if let Some((_, packet)) = self
                .input
                .container
                .packets()
                .find(|(stream, _)| stream.index() == self.index)
            {
                self.decoder.send_packet(&packet)?;
            } else {
                self.decoder.send_eof()?;
                self.eof = true;
            }
        }
    }
}

fn attach_hardware(
    context: &mut ff::codec::context::Context,
) -> Option<Box<ff::ffi::AVPixelFormat>> {
    use ff::ffi::{self as raw, AVHWDeviceType::*};
    let devices = if cfg!(target_os = "macos") {
        &[AV_HWDEVICE_TYPE_VIDEOTOOLBOX][..]
    } else if cfg!(target_os = "windows") {
        &[
            AV_HWDEVICE_TYPE_D3D11VA,
            AV_HWDEVICE_TYPE_D3D12VA,
            AV_HWDEVICE_TYPE_CUDA,
            AV_HWDEVICE_TYPE_DXVA2,
        ][..]
    } else {
        &[
            AV_HWDEVICE_TYPE_VAAPI,
            AV_HWDEVICE_TYPE_VULKAN,
            AV_HWDEVICE_TYPE_CUDA,
        ][..]
    };
    // SAFETY: The unopened context owns any installed AVBufferRef. The returned Box
    // keeps the callback's opaque format alive for the decoder's lifetime.
    unsafe {
        let context = context.as_mut_ptr();
        let decoder = raw::avcodec_find_decoder((*context).codec_id);
        if decoder.is_null() {
            return None;
        }
        for &device_type in devices {
            for index in 0.. {
                let Some(config) = raw::avcodec_get_hw_config(decoder, index).as_ref() else {
                    break;
                };
                if config.device_type != device_type
                    || config.methods & raw::AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX as i32 == 0
                {
                    continue;
                }
                let mut device = std::ptr::null_mut();
                let result = raw::av_hwdevice_ctx_create(
                    &mut device,
                    device_type,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    0,
                );
                if result < 0 {
                    break;
                }
                let mut format = Box::new(config.pix_fmt);
                (*context).hw_device_ctx = device;
                (*context).opaque = (&mut *format as *mut raw::AVPixelFormat).cast();
                (*context).get_format = Some(select_pixel_format);
                return Some(format);
            }
        }
    }
    None
}

unsafe extern "C" fn select_pixel_format(
    context: *mut ff::ffi::AVCodecContext,
    mut formats: *const ff::ffi::AVPixelFormat,
) -> ff::ffi::AVPixelFormat {
    use ff::ffi::{self as raw, AVPixelFormat::AV_PIX_FMT_NONE};
    // SAFETY: FFmpeg supplies a live context with our opaque value and a
    // non-null AV_PIX_FMT_NONE-terminated array.
    unsafe {
        let requested = *(*context).opaque.cast::<raw::AVPixelFormat>();
        let mut fallback = AV_PIX_FMT_NONE;
        while *formats != AV_PIX_FMT_NONE {
            let format = *formats;
            let desc = raw::av_pix_fmt_desc_get(format);
            if format == requested {
                return format;
            }
            if fallback == AV_PIX_FMT_NONE
                && desc
                    .as_ref()
                    .is_some_and(|desc| desc.flags & raw::AV_PIX_FMT_FLAG_HWACCEL as u64 == 0)
            {
                fallback = format;
            }
            formats = formats.add(1);
        }
        fallback
    }
}

struct VideoConverter {
    scaler: Option<scaling::Context>,
    converted: ff::frame::Video,
    gpu_scaler: Option<preview_scale::Scaler>,
    gpu_scaler_failed: bool,
}

impl Default for VideoConverter {
    fn default() -> Self {
        Self {
            scaler: None,
            converted: ff::frame::Video::empty(),
            gpu_scaler: None,
            gpu_scaler_failed: false,
        }
    }
}

impl VideoConverter {
    fn convert(&mut self, frame: &ff::frame::Video) -> Result<Picture> {
        let dimensions = (frame.width(), frame.height());
        let scale = (1600.0 / f64::from(dimensions.0))
            .min(900.0 / f64::from(dimensions.1))
            .min(1.0);
        let width = (f64::from(dimensions.0) * scale).round().max(1.0) as u32;
        let height = (f64::from(dimensions.1) * scale).round().max(1.0) as u32;
        if !self.gpu_scaler_failed && preview_scale::Scaler::supported(frame) {
            match self.convert_vaapi(frame, (width, height)) {
                Ok(picture) => return Ok(picture),
                Err(error) => {
                    crate::debug_log::event(
                        "media.preview.gpu_fallback",
                        format_args!("{error:#}"),
                    );
                    self.gpu_scaler = None;
                    self.gpu_scaler_failed = true;
                }
            }
        }
        // SAFETY: The decoded frame owns its hardware pool reference, if present.
        let hardware = unsafe { !(*frame.as_ptr()).hw_frames_ctx.is_null() };
        let downloaded = hardware
            .then(|| preview_scale::download(frame))
            .transpose()?;
        let frame = downloaded.as_ref().unwrap_or(frame);
        if self.scaler.as_ref().is_none_or(|scaler| {
            let input = scaler.input();
            (input.width, input.height) != dimensions || input.format != frame.format()
        }) {
            self.scaler = Some(scaling::Context::get(
                frame.format(),
                dimensions.0,
                dimensions.1,
                Pixel::BGRA,
                width,
                height,
                scaling::Flags::FAST_BILINEAR,
            )?);
            self.converted = ff::frame::Video::empty();
        }
        self.scaler
            .as_mut()
            .unwrap()
            .run(frame, &mut self.converted)?;
        Ok(Picture::from_bgra(&self.converted))
    }

    fn convert_vaapi(&mut self, frame: &ff::frame::Video, size: (u32, u32)) -> Result<Picture> {
        if self
            .gpu_scaler
            .as_ref()
            .is_none_or(|scaler| !scaler.accepts(frame, size))
        {
            self.gpu_scaler = Some(preview_scale::Scaler::new(frame, size)?);
            crate::debug_log::event(
                "media.preview.gpu",
                format_args!("VA-API {}x{}", size.0, size.1),
            );
        }
        let frame = self
            .gpu_scaler
            .as_mut()
            .expect("configured GPU scaler")
            .convert(frame)?;
        Ok(Picture::from_bgra(&frame))
    }
}

impl Picture {
    fn from_bgra(frame: &ff::frame::Video) -> Self {
        let (width, height) = (frame.width(), frame.height());
        let stride = frame.stride(0);
        let row_bytes = width as usize * 4;
        let mut bgra = Vec::with_capacity(row_bytes * height as usize);
        for row in frame.data(0).chunks_exact(stride).take(height as usize) {
            bgra.extend_from_slice(&row[..row_bytes]);
        }
        for alpha in bgra[3..].iter_mut().step_by(4) {
            *alpha = 255;
        }
        Self {
            width,
            height,
            bgra,
        }
    }
}

struct AudioReader {
    input: Input,
    decoder: ff::decoder::Audio,
    index: usize,
    time_base: f64,
    converter: Option<resampling::Context>,
    rate: u32,
    next_sample: Option<i64>,
    eof: bool,
}

/// A short mono excerpt on the same presentation clock as the waveform.
pub(crate) fn audio_excerpt(
    path: &Path,
    index: usize,
    start: f64,
    duration: f64,
    rate: u32,
) -> Result<Vec<i16>> {
    ensure!(
        (0.0..=30.).contains(&duration) && start >= 0.,
        "Invalid audio interval"
    );
    let mut reader = AudioReader::open(path, index, rate)?;
    reader.seek(start)?;
    let first = (start * f64::from(rate)).round() as i64;
    let mut pcm = vec![0; (duration * f64::from(rate)).round() as usize];
    let mut decoded = false;
    while let Some((at, samples)) = reader.next()? {
        let offset = at.saturating_sub(first);
        if offset >= pcm.len() as i64 {
            break;
        }
        let skip = offset.saturating_neg().max(0) as usize;
        let dest = &mut pcm[offset.max(0) as usize..];
        for (sample, [l, r]) in dest.iter_mut().zip(samples.into_iter().skip(skip)) {
            *sample = ((l + r) * 0.5 * f32::from(i16::MAX)) as i16;
            decoded = true;
        }
    }
    ensure!(decoded, "No audio in this interval");
    Ok(pcm)
}

pub(crate) fn audio_activity(
    path: &Path,
    index: usize,
    method: track_sync::Method,
) -> Result<track_sync::AudioActivity> {
    let mut reader = AudioReader::open(path, index, method.sample_rate())?;
    let mut activity = track_sync::AudioFeatures::new(method);
    let duration = reader.input.info.duration;
    while let Some((start, samples)) = reader.next()? {
        ensure!(
            duration <= 0.0 || start as f64 / f64::from(method.sample_rate()) <= duration + 1.0,
            "An audio frame timestamp is outside the media duration"
        );
        activity.push(start, &samples);
    }
    Ok(activity.finish())
}

impl AudioReader {
    fn open(path: &Path, index: usize, rate: u32) -> Result<Self> {
        let input = Input::open(path)?;
        let stream = input
            .container
            .stream(index)
            .filter(|stream| stream.parameters().medium() == Medium::Audio)
            .context("The audio stream no longer exists")?;
        let (index, time_base) = (stream.index(), f64::from(stream.time_base()));
        let decoder = ff::codec::context::Context::from_parameters(stream.parameters())?
            .decoder()
            .audio()?;
        Ok(Self {
            input,
            decoder,
            index,
            time_base,
            converter: None,
            rate,
            next_sample: None,
            eof: false,
        })
    }

    fn seek(&mut self, time: f64) -> Result<()> {
        self.input.seek((time - 0.10).max(0.0))?;
        self.decoder.flush();
        self.converter = None;
        self.next_sample = None;
        self.eof = false;
        Ok(())
    }

    fn next(&mut self) -> Result<Option<(i64, Vec<[f32; 2]>)>> {
        loop {
            let mut raw = ff::frame::Audio::empty();
            match self.decoder.receive_frame(&mut raw) {
                Ok(()) => {
                    let damaged = raw.has_decode_errors() || raw.is_corrupt();
                    let mut layout = raw.channel_layout();
                    if layout.is_empty() {
                        layout = ff::ChannelLayout::default(i32::from(raw.channels()));
                    }
                    let timestamp = raw.timestamp().map(|pts| {
                        ((pts as f64 * self.time_base - self.input.origin) * f64::from(self.rate))
                            .round() as i64
                    });
                    let reconfigure = self.converter.as_ref().is_none_or(|converter| {
                        let input = converter.input();
                        input.format != raw.format()
                            || input.channel_layout != layout
                            || input.rate != raw.rate()
                    });
                    if reconfigure {
                        self.converter = Some(resampling::Context::get(
                            raw.format(),
                            layout,
                            raw.rate(),
                            Sample::F32(Type::Packed),
                            ff::ChannelLayout::STEREO,
                            self.rate,
                        )?);
                    }
                    if raw.channel_layout().is_empty() {
                        raw.set_channel_layout(layout);
                    }
                    let converter = self.converter.as_mut().unwrap();
                    let expected = self.next_sample.unwrap_or_else(|| timestamp.unwrap_or(0));
                    let anchor = timestamp
                        .filter(|t| reconfigure || (t - expected).abs() > i64::from(self.rate) / 10)
                        .unwrap_or(expected);
                    let samples = (raw.samples() as u64 * u64::from(self.rate))
                        .div_ceil(u64::from(raw.rate())) as usize
                        + 256;
                    let mut output = ff::frame::Audio::new(
                        Sample::F32(Type::Packed),
                        samples,
                        ff::ChannelLayout::STEREO,
                    );
                    converter.run(&raw, &mut output)?;
                    // Some decoders repeat the previous block when concealing an error.
                    // Keep the frame's duration but prevent the damaged audio from playing.
                    let samples: Vec<_> = if damaged {
                        vec![[0.0; 2]; output.samples()]
                    } else {
                        output
                            .plane::<(f32, f32)>(0)
                            .iter()
                            .map(|&(l, r)| [l, r])
                            .collect()
                    };
                    self.next_sample = Some(anchor + samples.len() as i64);
                    if !samples.is_empty() {
                        return Ok(Some((anchor, samples)));
                    }
                }
                Err(ff::Error::Eof) => return Ok(None),
                Err(ff::Error::Other { errno }) if errno == ff::error::EAGAIN => {
                    if self.eof {
                        return Ok(None);
                    }
                    if let Some((_, packet)) = self
                        .input
                        .container
                        .packets()
                        .find(|(stream, _)| stream.index() == self.index)
                    {
                        match self.decoder.send_packet(&packet) {
                            Ok(()) => {}
                            Err(ff::Error::InvalidData) => self.converter = None,
                            Err(error) => return Err(error.into()),
                        }
                    } else {
                        self.decoder.send_eof()?;
                        self.eof = true;
                    }
                }
                Err(ff::Error::InvalidData) => self.converter = None,
                Err(error) => return Err(error.into()),
            }
        }
    }
}

#[derive(Default)]
struct AudioBuffer {
    speed: Option<f64>,
    fraction: f64,
    epoch: u64,
    cursor: i64,
    playing: bool,
    rate: u32,
    queue: VecDeque<(i64, Vec<[f32; 2]>)>,
    next_chunk: usize,
}

impl AudioBuffer {
    fn reset(&mut self, epoch: u64, time: f64, playing: bool) {
        self.epoch = epoch;
        self.fraction = 0.;
        self.cursor = (time * f64::from(self.rate)).round() as i64;
        self.playing = playing;
        self.queue.clear();
        self.next_chunk = 0;
    }

    fn reposition(&mut self, time: f64) -> bool {
        let cursor = (time * f64::from(self.rate)).round() as i64;
        if self.playing
            && let (Some((first, _)), Some((last, samples))) =
                (self.queue.front(), self.queue.back())
            && (*first..*last + samples.len() as i64).contains(&cursor)
        {
            self.cursor = cursor;
            self.next_chunk = 0;
            return true;
        }
        false
    }

    fn render<T: cpal::Sample + cpal::FromSample<f32>>(
        &mut self,
        output: &mut [T],
        channels: usize,
    ) {
        for frame in output.chunks_mut(channels) {
            let mut sample = [0.0, 0.0];
            if self.playing && self.rate != 0 {
                // Keep one second of history so small backward drags can play
                // immediately without seeking the source on every pointer event.
                while self
                    .queue
                    .get(self.next_chunk)
                    .is_some_and(|(at, chunk)| *at + chunk.len() as i64 <= self.cursor)
                {
                    self.next_chunk += 1;
                }
                while self.next_chunk > 0
                    && self.queue.front().is_some_and(|(at, chunk)| {
                        *at + chunk.len() as i64 <= self.cursor - i64::from(self.rate)
                    })
                {
                    self.queue.pop_front();
                    self.next_chunk -= 1;
                }
                if let Some((at, chunk)) = self.queue.get(self.next_chunk)
                    && let Ok(index) = usize::try_from(self.cursor - at)
                {
                    sample = chunk[index];
                }
                self.fraction += self.speed.unwrap_or(1.);
                let advance = self.fraction as i64;
                self.cursor += advance;
                self.fraction -= advance as f64;
            }
            if channels == 1 {
                frame[0] = T::from_sample((sample[0] + sample[1]) * 0.5);
            } else {
                for (index, value) in frame.iter_mut().enumerate() {
                    *value = T::from_sample(sample.get(index).copied().unwrap_or(0.0));
                }
            }
        }
    }
}

fn output_audio(
    buffer: Arc<Mutex<AudioBuffer>>,
    failures: mpsc::SyncSender<cpal::StreamError>,
) -> Result<(cpal::Stream, u32)> {
    let device = cpal::default_host()
        .default_output_device()
        .context("No audio device")?;
    let supported = device.default_output_config()?;
    let config = supported.config();
    let channels = usize::from(config.channels);
    fn build<T: cpal::SizedSample + cpal::FromSample<f32>>(
        device: &cpal::Device,
        config: &cpal::StreamConfig,
        channels: usize,
        buffer: Arc<Mutex<AudioBuffer>>,
        failures: mpsc::SyncSender<cpal::StreamError>,
    ) -> Result<cpal::Stream> {
        Ok(device.build_output_stream(
            config,
            move |output: &mut [T], _| {
                if let Ok(mut buffer) = buffer.try_lock() {
                    buffer.render(output, channels);
                } else {
                    output.fill(T::EQUILIBRIUM);
                }
            },
            move |error| {
                // The backend can recover from an underrun on the same stream.
                if error != cpal::StreamError::BufferUnderrun {
                    let _ = failures.try_send(error);
                }
            },
            None,
        )?)
    }
    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => build::<f32>(&device, &config, channels, buffer, failures)?,
        cpal::SampleFormat::F64 => build::<f64>(&device, &config, channels, buffer, failures)?,
        cpal::SampleFormat::I16 => build::<i16>(&device, &config, channels, buffer, failures)?,
        cpal::SampleFormat::U16 => build::<u16>(&device, &config, channels, buffer, failures)?,
        cpal::SampleFormat::I32 => build::<i32>(&device, &config, channels, buffer, failures)?,
        cpal::SampleFormat::U32 => build::<u32>(&device, &config, channels, buffer, failures)?,
        _ => anyhow::bail!("Unsupported audio output sample format"),
    };
    Ok((stream, config.sample_rate))
}

const AUDIO_RETRY_INITIAL: Duration = Duration::from_millis(100);
const AUDIO_RETRY_MAX: Duration = Duration::from_secs(2);
const AUDIO_RECOVERY_WINDOW: Duration = Duration::from_secs(1);

enum AudioFailure {
    Output(anyhow::Error),
    Track(anyhow::Error),
}

fn audio_worker(
    path: &Path,
    index: usize,
    control: &Control,
    shared: &Arc<Mutex<AudioBuffer>>,
    events: &mpsc::Sender<Event>,
) {
    let mut failed_track_run = None;
    let mut reconnect_run = 0;
    let mut retry_delay = AUDIO_RETRY_INITIAL;
    loop {
        let request = control.request.lock().unwrap();
        let request = control
            .wake
            .wait_while(request, |request| {
                !control.stopped()
                    && (!request.playing || failed_track_run == Some(request.play_run))
            })
            .unwrap();
        if control.stopped() {
            return;
        }
        if reconnect_run != request.play_run {
            retry_delay = AUDIO_RETRY_INITIAL;
        }
        drop(request);
        match play_audio(path, index, control, shared, &mut retry_delay) {
            Ok(()) => return,
            Err(AudioFailure::Output(error)) => {
                crate::debug_log::event("audio.output.failed", format_args!("{error:#}"));
                let request = control.request.lock().unwrap();
                if !request.playing || control.stopped() {
                    continue;
                }
                if reconnect_run != request.play_run {
                    reconnect_run = request.play_run;
                    retry_delay = AUDIO_RETRY_INITIAL;
                }
                if retry_delay == AUDIO_RETRY_MAX {
                    control.audio_reconnecting.store(true, Ordering::Relaxed);
                }
                drop(
                    control
                        .wake
                        .wait_timeout_while(request, retry_delay, |request| {
                            !control.stopped()
                                && request.playing
                                && request.play_run == reconnect_run
                        })
                        .unwrap(),
                );
                retry_delay = (retry_delay * 2).min(AUDIO_RETRY_MAX);
            }
            Err(AudioFailure::Track(error)) => {
                let request = control.request.lock().unwrap();
                control.audio_reconnecting.store(false, Ordering::Relaxed);
                if request.playing && !control.stopped() {
                    failed_track_run = Some(request.play_run);
                    let _ = events.send(Event::Warning(format!(
                        "Could not read audio track: {error:#}"
                    )));
                }
            }
        }
    }
}

fn play_audio(
    path: &Path,
    index: usize,
    control: &Control,
    shared: &Arc<Mutex<AudioBuffer>>,
    retry_delay: &mut Duration,
) -> std::result::Result<(), AudioFailure> {
    // The platform can report the same failed poll repeatedly until its stream
    // is dropped. Give the worker one error and let it close the device.
    let (report, failures) = mpsc::sync_channel(1);
    // Some backends deliver callbacks as soon as the stream is created.
    // Keep them silent until the replacement stream has the current playhead.
    shared.lock().unwrap().rate = 0;
    let (stream, rate) = output_audio(Arc::clone(shared), report).map_err(AudioFailure::Output)?;
    let mut audio = AudioReader::open(path, index, rate).map_err(AudioFailure::Track)?;
    {
        let request = control.request.lock().unwrap();
        let mut buffer = shared.lock().unwrap();
        buffer.rate = rate;
        buffer.reset(request.audio_epoch, request.audio_time(), request.playing);
    }
    stream
        .play()
        .map_err(|error| AudioFailure::Output(error.into()))?;
    let started = Instant::now();
    let (mut epoch, mut eof) = (0, false);
    while !control.stopped() {
        if let Ok(error) = failures.try_recv() {
            return Err(AudioFailure::Output(error.into()));
        }
        if *retry_delay > AUDIO_RETRY_INITIAL && started.elapsed() >= AUDIO_RECOVERY_WINDOW {
            *retry_delay = AUDIO_RETRY_INITIAL;
            control.audio_reconnecting.store(false, Ordering::Relaxed);
            crate::debug_log::event("audio.output.recovered", format_args!(""));
        }
        let request = *control.request.lock().unwrap();
        if request.audio_epoch != epoch {
            epoch = request.audio_epoch;
            let at = request.audio_time();
            let duration = audio.input.info.duration;
            eof = duration > 0. && at >= duration;
            if request.playing && !eof {
                audio.seek(at.max(0.)).map_err(AudioFailure::Track)?;
            }
        }
        let needs_audio = if request.playing && !eof {
            let buffer = shared.lock().unwrap();
            buffer.queue.back().is_none_or(|(at, samples)| {
                at + (samples.len() as i64) < buffer.cursor + i64::from(rate) / 2
            })
        } else {
            false
        };
        if needs_audio {
            match audio.next().map_err(AudioFailure::Track)? {
                Some((at, data)) => {
                    let mut buffer = shared.lock().unwrap();
                    if buffer.epoch == epoch && buffer.cursor < at + data.len() as i64 {
                        buffer.queue.push_back((at, data));
                    }
                }
                None => eof = true,
            }
        } else {
            let guard = control.request.lock().unwrap();
            drop(
                control
                    .wake
                    .wait_timeout(guard, Duration::from_millis(16))
                    .unwrap(),
            );
        }
    }
    Ok(())
}

const FFT_SIZE: usize = 256;

fn spectrum(samples: &[f32; FFT_SIZE]) -> [u8; 32] {
    let mut real = [0.0_f32; FFT_SIZE];
    let mut imaginary = [0.0_f32; FFT_SIZE];
    for (i, &sample) in samples.iter().enumerate() {
        let position = i.reverse_bits() >> (usize::BITS - FFT_SIZE.ilog2());
        let window = (1.0 - (i as f32 / (FFT_SIZE - 1) as f32 * std::f32::consts::TAU).cos()) * 0.5;
        real[position] = sample * window;
    }
    let mut width = 2;
    while width <= FFT_SIZE {
        let half = width / 2;
        for k in 0..half {
            let (sin, cos) = (-std::f32::consts::TAU * k as f32 / width as f32).sin_cos();
            for a in (k..FFT_SIZE).step_by(width) {
                let b = a + half;
                let r = real[b] * cos - imaginary[b] * sin;
                let i = real[b] * sin + imaginary[b] * cos;
                real[b] = real[a] - r;
                imaginary[b] = imaginary[a] - i;
                real[a] += r;
                imaginary[a] += i;
            }
        }
        width *= 2;
    }
    std::array::from_fn(|band| {
        let low = (2.0_f32.powf(7.0 * band as f32 / 32.0).floor() as usize).max(1);
        let high = (2.0_f32.powf(7.0 * (band + 1) as f32 / 32.0).ceil() as usize)
            .max(low + 1)
            .min(FFT_SIZE / 2);
        let peak = (low..high)
            .map(|bin| real[bin].hypot(imaginary[bin]))
            .fold(0.0, f32::max);
        let db = 20.0 * (peak / (FFT_SIZE as f32 * 0.25)).max(1e-8).log10();
        ((db + 72.0) / 72.0 * 255.0).clamp(0.0, 255.0) as u8
    })
}

fn waveform(
    path: &Path,
    index: usize,
    duration: f64,
    control: &Control,
    events: &mpsc::Sender<Event>,
) -> Result<()> {
    let rate = 8_000;
    let per_second = (400_000.0 / duration.max(1.0)).clamp(0.1, 100.0);
    let mut audio = AudioReader::open(path, index, rate)?;
    let mut peaks: Vec<f32> = Vec::new();
    let spectrum_rate =
        (160_000.0 / duration.max(1.0)).clamp(0.1, f64::from(rate) / FFT_SIZE as f64);
    let mut spectrogram = Vec::<[u8; 32]>::new();
    let mut block = [0.0; FFT_SIZE];
    let mut fill = 0;
    let mut published = Instant::now();
    while !control.stopped() {
        let Some((first, chunk)) = audio.next()? else {
            break;
        };
        for (offset, sample) in chunk.into_iter().enumerate() {
            let at = first + offset as i64;
            if at < 0 {
                continue;
            }
            let index = (at as f64 * per_second / f64::from(rate)) as usize;
            if index >= 500_000 {
                break;
            }
            if index >= peaks.len() {
                peaks.resize(index + 1, 0.0);
            }
            peaks[index] = peaks[index].max(sample[0].abs().max(sample[1].abs()).min(1.0));
            block[fill] = (sample[0] + sample[1]) * 0.5;
            fill += 1;
            if fill == FFT_SIZE {
                let at = (at - FFT_SIZE as i64 / 2).max(0);
                let bin = (at as f64 * spectrum_rate / f64::from(rate)).round() as usize;
                if bin < 170_000 {
                    if bin >= spectrogram.len() {
                        spectrogram.resize(bin + 1, [0; 32]);
                    }
                    for (old, new) in spectrogram[bin].iter_mut().zip(spectrum(&block)) {
                        *old = (*old).max(new);
                    }
                }
                fill = 0;
            }
        }
        if published.elapsed() >= Duration::from_millis(600) {
            let _ = events.send(Event::Waveform(Waveform {
                peaks: Arc::new(PeakEnvelope::new(peaks.clone())),
                bins_per_second: per_second,
                spectrum: Arc::new(spectrogram.clone()),
                spectrum_per_second: spectrum_rate,
                complete: false,
            }));
            published = Instant::now();
        }
    }
    if !control.stopped() {
        let _ = events.send(Event::Waveform(Waveform {
            peaks: Arc::new(PeakEnvelope::new(peaks)),
            bins_per_second: per_second,
            spectrum: Arc::new(spectrogram),
            spectrum_per_second: spectrum_rate,
            complete: true,
        }));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires FFmpeg with libsvtav1 and libx264 encoders"]
    fn seeks_on_the_selected_av1_stream() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("av1-seek.mkv");
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/reproduce-av1-seek.sh");
        let status = std::process::Command::new("bash")
            .arg(script)
            .arg(&path)
            .status()?;
        ensure!(status.success(), "Generate the AV1 seek fixture");
        let mut input = Input::open(&path)?;
        let mut reader = VideoReader::open(&mut input, false)?;
        assert_eq!(reader.index, 1);

        for time in [10.25, 20.25, 5.75, 0.75] {
            reader.seek(time)?;
            let mut frames = VideoFrames::default();
            reader.advance_to(&mut frames, time, &|| true)?;
            let frame = frames.active.context("No frame decoded after seeking")?;
            assert!(
                (frame.pts - time).abs() <= 1.0 / 24.0,
                "{time}: {}",
                frame.pts
            );
        }
        Ok(())
    }

    #[test]
    fn rewinding_keeps_the_decoded_frames_in_playback_order() {
        let frame = |pts| VideoFrame {
            pts,
            decoded: None,
            image: None,
        };
        let mut frames = VideoFrames::default();
        for pts in 0..=MAX_PREVIEW_HISTORY + 2 {
            frames.advance(frame(pts as f64));
        }
        assert_eq!(frames.previous.len(), MAX_PREVIEW_HISTORY);
        assert_eq!(frames.previous.front().unwrap().pts, 2.0);
        let end = frames.active.as_ref().unwrap().pts;
        frames.next.push_back(frame(end + 1.0));

        frames.rewind(2);
        assert_eq!(frames.active.as_ref().unwrap().pts, end - 2.0);
        let next: Vec<_> = frames.next.iter().map(|frame| frame.pts).collect();
        assert_eq!(next, [end - 1.0, end, end + 1.0]);

        let following = frames.next.pop_front().unwrap();
        frames.advance(following);
        frames.rewind(1);
        assert_eq!(frames.active.unwrap().pts, end - 2.0);
    }

    #[test]
    fn preview_reuses_the_image_and_releases_the_decoded_frame() -> Result<()> {
        ff::init()?;
        let mut pixels = ff::frame::Video::new(Pixel::YUV420P, 32, 16);
        pixels.data_mut(0).fill(16);
        pixels.data_mut(1).fill(128);
        pixels.data_mut(2).fill(128);
        let mut frame = VideoFrame {
            pts: 1.0,
            decoded: Some(pixels),
            image: None,
        };
        let mut converter = VideoConverter::default();
        let first = frame.preview(1.0, 1.04, &mut converter)?;
        let reused = frame.preview(1.0, 1.05, &mut converter)?;
        assert!(frame.decoded.is_none());
        assert!(Arc::ptr_eq(&first.image, &reused.image));
        assert!(!first.timing.contains(1.045));
        assert!(reused.timing.contains(1.045));
        Ok(())
    }

    #[test]
    fn damaged_eac3_frame_preserves_timing_and_playback_continues() -> Result<()> {
        // Generated 440 Hz tone with one damaged E-AC-3 frame between clean frames.
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/damaged-eac3.mka");
        let mut reader = AudioReader::open(&path, 0, 48_000)?;
        let mut chunks = Vec::new();
        while let Some(chunk) = reader.next()? {
            chunks.push(chunk);
        }
        let audible = |samples: &[[f32; 2]]| samples.iter().any(|sample| sample[0].abs() > 0.01);
        assert!(chunks.windows(3).any(|chunks| {
            let [
                (before_at, before),
                (damaged_at, damaged),
                (after_at, after),
            ] = chunks
            else {
                return false;
            };
            audible(before)
                && damaged.iter().all(|sample| *sample == [0.0, 0.0])
                && audible(after)
                && before_at + before.len() as i64 == *damaged_at
                && damaged_at + damaged.len() as i64 == *after_at
        }));
        Ok(())
    }

    #[test]
    fn spectrum_resolves_a_tone_in_its_frequency_band() {
        let block = std::array::from_fn(|i| {
            (std::f32::consts::TAU * 1_000.0 * i as f32 / 8_000.0).sin() * 0.8
        });
        let bins = spectrum(&block);
        assert!(bins[22] > 225, "{bins:?}");
        assert!(bins[3] < 25, "{bins:?}");
    }

    #[test]
    fn preview_offset_shifts_audio_without_moving_video_or_losing_rewind_samples() {
        let mut request = Request {
            time: 0.1,
            audio_offset_ms: 102,
            ..Default::default()
        };
        let mut buffer = AudioBuffer {
            rate: 1000,
            ..Default::default()
        };
        buffer.reset(1, request.audio_time(), true);
        buffer.queue.push_back((0, vec![[0.25; 2]; 2]));
        buffer.queue.push_back((2, vec![[0.5; 2]; 2]));
        let mut output = [0_f32; 6];
        buffer.render(&mut output, 1);
        assert_eq!(output, [0., 0., 0.25, 0.25, 0.5, 0.5]);
        request.audio_offset_ms = 99;
        assert!(buffer.reposition(request.audio_time()));
        buffer.render(&mut output[..2], 1);
        assert_eq!(output[..2], [0.25, 0.5]);
        request.audio_offset_ms = -50;
        assert!(!buffer.reposition(request.audio_time()));
        buffer.reset(2, request.audio_time(), true);
        assert_eq!(buffer.cursor, 150);
        assert_eq!(request.time, 0.1);
        assert_eq!(request.epoch, 0);
    }

    #[test]
    fn playback_speed_advances_audio_in_media_time() {
        let mut b = AudioBuffer {
            playing: true,
            rate: 8,
            speed: Some(0.5),
            ..Default::default()
        };
        b.queue
            .push_back((0, (0..8).map(|i| [i as f32 / 8.; 2]).collect()));
        let mut out = [0f32; 4];
        b.render(&mut out, 1);
        assert_eq!(out, [0., 0., 0.125, 0.125]);
        b.speed = Some(2.);
        b.render(&mut out, 1);
        assert_eq!(out, [0.25, 0.5, 0.75, 0.]);
        assert_eq!(b.cursor, 10);
    }

    #[test]
    fn audio_buffer_keeps_seek_generations_and_timestamps() {
        let mut buffer = AudioBuffer {
            rate: 4,
            ..AudioBuffer::default()
        };
        buffer.reset(1, 1.0, true);
        buffer.queue.push_back((5, vec![[0.5, -0.5], [0.25, 0.0]]));
        let mut output = [0.0_f32; 8];
        buffer.render(&mut output, 2);
        assert_eq!(output, [0.0, 0.0, 0.5, -0.5, 0.25, 0.0, 0.0, 0.0]);
        buffer.reset(2, 0.0, false);
        buffer.render(&mut output, 2);
        assert_eq!(output, [0.0; 8]);
        assert_eq!(buffer.cursor, 0);
    }
}
