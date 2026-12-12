pub(crate) mod sync;
mod timed_text;

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::path::{Path, PathBuf};
use std::{fs, io};

use anyhow::{Context, Result, ensure};
use clap::ValueEnum;
use ff::{Rational, Rescale, codec, format};
use ffmpeg_next as ff;

use crate::formats::{self, Format};
use crate::model::Project;
pub use crate::model::formatting::FontResource as Font;

const MICROSECONDS: Rational = Rational(1, 1_000_000);

#[derive(Debug)]
pub(crate) struct DestinationNotWritable(PathBuf);

impl fmt::Display for DestinationNotWritable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Cannot write to {}. Choose a writable folder for a copy",
            self.0.display()
        )
    }
}

fn destination_write_error(error: io::Error, directory: &Path) -> anyhow::Error {
    let restricted = matches!(
        error.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
    );
    let error = anyhow::Error::new(error);
    if restricted {
        error.context(DestinationNotWritable(directory.to_owned()))
    } else {
        error.context(format!("Write media in {}", directory.display()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum SubtitleFormat {
    Ass,
    Srt,
    Vtt,
    MovText,
}

impl SubtitleFormat {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ass => "ASS",
            Self::Srt => "SubRip",
            Self::Vtt => "WebVTT",
            Self::MovText => "Timed Text",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Ass => "ass",
            Self::Srt => "srt",
            Self::Vtt => "vtt",
            Self::MovText => "srt",
        }
    }

    fn muxer(self) -> &'static str {
        match self {
            Self::Vtt => "webvtt",
            _ => self.extension(),
        }
    }

    fn from_codec(codec: codec::Id) -> Option<Self> {
        match codec {
            codec::Id::ASS | codec::Id::SSA => Some(Self::Ass),
            codec::Id::SUBRIP => Some(Self::Srt),
            codec::Id::WEBVTT => Some(Self::Vtt),
            codec::Id::MOV_TEXT => Some(Self::MovText),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrackMetadata {
    pub title: String,
    pub language: String,
    pub default: bool,
    pub forced: bool,
}

impl TrackMetadata {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.title.contains('\0'),
            "The track title contains an invalid character"
        );
        ensure!(
            self.language.is_empty()
                || (self.language.len() == 3
                    && self.language.bytes().all(|byte| byte.is_ascii_alphabetic())),
            "Enter a three-letter language code such as eng or rus"
        );
        Ok(())
    }

    fn from_stream(stream: &format::stream::Stream<'_>) -> Self {
        let metadata = stream.metadata();
        let title = metadata.get("title").or_else(|| {
            metadata.get("handler_name").filter(|name| {
                !matches!(
                    *name,
                    "SubtitleHandler"
                        | "Subtitle Media Handler"
                        | "SoundHandler"
                        | "Sound Media Handler"
                )
            })
        });
        Self {
            title: title.unwrap_or_default().into(),
            language: metadata
                .get("language")
                .filter(|lang| *lang != "und")
                .unwrap_or_default()
                .into(),
            default: stream
                .disposition()
                .contains(format::stream::Disposition::DEFAULT),
            forced: stream
                .disposition()
                .contains(format::stream::Disposition::FORCED),
        }
    }

    fn label(&self, mut description: String) -> String {
        for value in [&self.title, &self.language]
            .into_iter()
            .filter(|value| !value.is_empty())
        {
            description.push_str(" · ");
            description.push_str(value);
        }
        description
    }
}

#[derive(Clone, Debug)]
pub struct Track {
    pub index: usize,
    pub format: SubtitleFormat,
    pub metadata: TrackMetadata,
}

impl Track {
    pub fn label(&self) -> String {
        self.metadata
            .label(format!("{} · {}", self.index, self.format.label()))
    }
}

#[derive(Clone, Debug)]
pub struct AudioTrack {
    pub index: usize,
    pub codec: &'static str,
    pub metadata: TrackMetadata,
}

impl AudioTrack {
    pub fn label(&self) -> String {
        self.metadata
            .label(format!("{} · {}", self.index, self.codec))
    }
}

pub fn audio_tracks(input: &format::context::Input) -> Vec<AudioTrack> {
    input
        .streams()
        .filter(|stream| stream.parameters().medium() == ff::media::Type::Audio)
        .map(|stream| AudioTrack {
            index: stream.index(),
            codec: stream.parameters().id().name(),
            metadata: TrackMetadata::from_stream(&stream),
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    Matroska,
    Mp4,
    Mov,
    WebM,
}

impl Container {
    pub const ALL: [Self; 4] = [Self::Matroska, Self::Mp4, Self::Mov, Self::WebM];

    pub fn from_path(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "mkv" | "mka" => Some(Self::Matroska),
            "mp4" | "m4v" | "m4a" => Some(Self::Mp4),
            "mov" => Some(Self::Mov),
            "webm" => Some(Self::WebM),
            _ => None,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Matroska => "mkv",
            Self::Mp4 => "mp4",
            Self::Mov => "mov",
            Self::WebM => "webm",
        }
    }

    fn muxer(self) -> &'static str {
        match self {
            Self::Matroska => "matroska",
            _ => self.extension(),
        }
    }

    pub fn formats(self) -> &'static [SubtitleFormat] {
        use SubtitleFormat::*;
        match self {
            Self::Matroska => &[Ass, Srt, Vtt],
            Self::Mp4 | Self::Mov => &[MovText],
            Self::WebM => &[Vtt],
        }
    }
}

pub fn inspect(input: &format::context::Input) -> Vec<Track> {
    input
        .streams()
        .filter_map(|stream| {
            let format = SubtitleFormat::from_codec(stream.parameters().id())?;
            Some(Track {
                index: stream.index(),
                format,
                metadata: TrackMetadata::from_stream(&stream),
            })
        })
        .collect()
}

pub fn fonts(input: &format::context::Input) -> Vec<Font> {
    input
        .streams()
        .filter_map(|stream| {
            let parameters = stream.parameters();
            if parameters.medium() != ff::media::Type::Attachment {
                return None;
            }
            // SAFETY: The attachment is owned by this live input and copied before it closes.
            let data = unsafe {
                let raw = &*parameters.as_ptr();
                if raw.extradata.is_null() || raw.extradata_size <= 0 {
                    return None;
                }
                std::slice::from_raw_parts(raw.extradata, raw.extradata_size as usize)
            };
            // Some Matroska muxers use font/ttf or font/otf, which FFmpeg
            // can expose as attachments without a recognized codec.
            if !matches!(parameters.id(), codec::Id::TTF | codec::Id::OTF)
                && ttf_parser::Face::parse(data, 0).is_err()
            {
                return None;
            }
            let filename = stream
                .metadata()
                .get("filename")
                .map_or_else(|| format!("attachment-{}", stream.index()), str::to_owned);
            Some(Font::new(filename, data.to_vec()))
        })
        .collect()
}

pub fn tracks(path: &Path) -> Result<Vec<Track>> {
    ff::init()?;
    Ok(inspect(&open(path)?))
}

fn open(path: &Path) -> Result<format::context::Input> {
    let container = Container::from_path(path).context("Choose an MKV, MP4, MOV, or WebM file")?;
    let input = format::input(path).with_context(|| format!("Open {}", path.display()))?;
    let demuxer = match container {
        Container::Matroska | Container::WebM => "matroska",
        Container::Mp4 | Container::Mov => "mov",
    };
    ensure!(
        input.format().name().split(',').any(|name| name == demuxer),
        "The file format does not match the container extension"
    );
    Ok(input)
}

pub fn extract(path: &Path, index: usize) -> Result<(Project, Vec<&'static str>)> {
    ff::init()?;
    let input = open(path)?;
    let format = input
        .stream(index)
        .and_then(|stream| SubtitleFormat::from_codec(stream.parameters().id()))
        .context("That stream is not an editable text subtitle track")?;
    extract_from(input, path, index, format)
}

fn extract_from(
    mut input: format::context::Input,
    path: &Path,
    index: usize,
    subtitle_format: SubtitleFormat,
) -> Result<(Project, Vec<&'static str>)> {
    if subtitle_format == SubtitleFormat::MovText {
        return timed_text::extract(&mut input, path, index);
    }
    let temp = tempfile::tempdir()?;
    let subtitle = temp
        .path()
        .join(format!("track.{}", subtitle_format.extension()));
    let mut output = format::output_as(&subtitle, subtitle_format.muxer())?;
    let source = input.stream(index).context("Subtitle stream disappeared")?;
    let from = source.time_base();
    copy_stream(&mut output, &source, source.parameters())?;
    output.write_header()?;
    let to = output.stream(0).unwrap().time_base();
    let offset = -origin(&input).rescale(MICROSECONDS, to);
    while let Some(mut packet) = read_packet(&mut input)? {
        if packet.stream() == index {
            write_packet(&mut output, &mut packet, 0, from, to, offset)?;
        }
    }
    output.write_trailer()?;
    drop(output);
    let (mut project, warnings) = formats::read(&subtitle)?;
    project.media = Some(path.canonicalize()?);
    Ok((project, warnings))
}

pub fn replace(
    path: &Path,
    index: usize,
    project: &Project,
    format: Option<SubtitleFormat>,
) -> Result<Vec<&'static str>> {
    remux(
        path,
        None,
        TrackEdit::Replace {
            index,
            format,
            project,
        },
    )
}

pub fn append(
    path: &Path,
    project: &Project,
    format: Option<SubtitleFormat>,
    metadata: &TrackMetadata,
) -> Result<Vec<&'static str>> {
    remux(
        path,
        None,
        TrackEdit::Add {
            format,
            metadata,
            project,
        },
    )
}

pub fn export(
    source: &Path,
    output: &Path,
    project: &Project,
    format: Option<SubtitleFormat>,
    metadata: &TrackMetadata,
) -> Result<Vec<&'static str>> {
    remux(
        source,
        Some(output),
        TrackEdit::Add {
            format,
            metadata,
            project,
        },
    )
}

pub fn update_metadata(
    path: &Path,
    output: Option<&Path>,
    index: usize,
    metadata: &TrackMetadata,
) -> Result<()> {
    remux(path, output, TrackEdit::Metadata { index, metadata }).map(|_| ())
}

pub fn append_file(
    source: &Path,
    output: Option<&Path>,
    subtitle: &Path,
    metadata: &TrackMetadata,
) -> Result<Vec<&'static str>> {
    let (project, mut warnings) = formats::read(subtitle)?;
    let container =
        Container::from_path(output.unwrap_or(source)).context("Unsupported media container")?;
    let preferred = match Format::from_path(subtitle)? {
        Format::Srt => SubtitleFormat::Srt,
        Format::Vtt => SubtitleFormat::Vtt,
        _ => SubtitleFormat::Ass,
    };
    let format = container
        .formats()
        .contains(&preferred)
        .then_some(preferred);
    warnings.extend(remux(
        source,
        output,
        TrackEdit::Add {
            format,
            metadata,
            project: &project,
        },
    )?);
    Ok(warnings)
}

pub fn append_audio(
    path: &Path,
    output: Option<&Path>,
    audio: &Path,
    metadata: &TrackMetadata,
) -> Result<()> {
    remux(path, output, TrackEdit::Audio { audio, metadata }).map(|_| ())
}

enum TrackEdit<'a> {
    Replace {
        index: usize,
        format: Option<SubtitleFormat>,
        project: &'a Project,
    },
    Add {
        format: Option<SubtitleFormat>,
        metadata: &'a TrackMetadata,
        project: &'a Project,
    },
    Metadata {
        index: usize,
        metadata: &'a TrackMetadata,
    },
    Audio {
        audio: &'a Path,
        metadata: &'a TrackMetadata,
    },
}

struct Captions {
    parameters: codec::Parameters,
    time_base: Rational,
    packets: VecDeque<ff::Packet>,
    warnings: Vec<&'static str>,
}

impl Captions {
    fn prepare(project: &Project, chosen: SubtitleFormat, replacing: bool) -> Result<Self> {
        if chosen == SubtitleFormat::MovText {
            return timed_text::prepare(project, replacing);
        }
        let scratch = tempfile::tempdir()?;
        let subtitle = scratch.path().join(format!("track.{}", chosen.extension()));
        let mut captions = project.clone();
        captions.media = None;
        let empty = captions.cues.is_empty()
            || (chosen != SubtitleFormat::Ass
                && captions.cues.iter().all(|cue| cue.text.trim().is_empty()));
        ensure!(
            !empty || replacing,
            "Add at least one subtitle cue supported by the selected format"
        );
        let warnings = formats::write(&captions, &subtitle)?;
        if empty {
            captions.add(0.0, 1.0, "Subtitle stream");
            formats::write(&captions, &subtitle)?;
        }
        let mut input = format::input(&subtitle).context("Read the encoded subtitle track")?;
        let stream = input
            .streams()
            .best(ff::media::Type::Subtitle)
            .context("No encoded subtitle stream")?;
        let index = stream.index();
        let mut prepared = Self {
            parameters: stream.parameters().clone(),
            time_base: stream.time_base(),
            packets: VecDeque::new(),
            warnings,
        };
        if !empty {
            while let Some(packet) = read_packet(&mut input)? {
                if packet.stream() == index {
                    prepared.packets.push_back(packet);
                }
            }
        }
        ensure!(
            replacing || !prepared.packets.is_empty(),
            "No subtitles could be encoded"
        );
        Ok(prepared)
    }
}

fn remux(
    source: &Path,
    destination: Option<&Path>,
    edit: TrackEdit<'_>,
) -> Result<Vec<&'static str>> {
    ff::init()?;
    let source = source.canonicalize()?;
    let in_place = destination.is_none();
    let destination = destination.unwrap_or(&source);
    ensure!(
        in_place || destination.canonicalize().ok().as_deref() != Some(&source),
        "Choose a different destination for the media copy"
    );
    let original = in_place.then(|| fs::metadata(&source)).transpose()?;
    let container = Container::from_path(destination)
        .context("Choose an MKV, MP4, MOV, or WebM destination")?;
    let mut input = if in_place {
        open(&source)?
    } else {
        format::input(&source)?
    };
    let mut replace = None;
    let mut captions = None;
    let mut audio = None;
    let mut metadata_edit = None;
    let mut new_metadata = None;
    let subtitles = match edit {
        TrackEdit::Replace {
            index,
            format,
            project,
        } => {
            let track = inspect(&input)
                .into_iter()
                .find(|track| track.index == index)
                .context("That stream is not an editable text subtitle track")?;
            replace = Some(index);
            Some((project, format.unwrap_or(track.format)))
        }
        TrackEdit::Add {
            format,
            metadata,
            project,
        } => {
            metadata.validate()?;
            new_metadata = Some(metadata);
            Some((project, format.unwrap_or(container.formats()[0])))
        }
        TrackEdit::Metadata { index, metadata } => {
            metadata.validate()?;
            ensure!(
                input
                    .stream(index)
                    .is_some_and(
                        |stream| stream.parameters().medium() == ff::media::Type::Audio
                            || SubtitleFormat::from_codec(stream.parameters().id()).is_some()
                    ),
                "That audio or subtitle track no longer exists"
            );
            metadata_edit = Some((index, metadata));
            None
        }
        TrackEdit::Audio {
            audio: path,
            metadata,
        } => {
            metadata.validate()?;
            audio = Some(AudioAttachment::open(path)?);
            new_metadata = Some(metadata);
            None
        }
    };
    let mut warnings = Vec::new();
    if let Some((project, chosen)) = subtitles {
        project.validate()?;
        ensure!(
            container.formats().contains(&chosen),
            "{} subtitles are unsupported in .{} containers",
            chosen.label(),
            container.extension()
        );
        let project = if let Some(video) = crate::media::video_stream(&input) {
            formats::for_video_canvas(project, crate::media::video_size(&video))
        } else {
            std::borrow::Cow::Borrowed(project)
        };
        let mut prepared = Captions::prepare(&project, chosen, replace.is_some())?;
        warnings.append(&mut prepared.warnings);
        captions = Some(prepared);
    }
    let mut rewritten = BTreeMap::new();
    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let temp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| destination_write_error(error, parent))?;
    let mut output = format::output_as(temp.path(), container.muxer())
        .with_context(|| format!("Create .{} output", container.extension()))?;
    let input_bases: Vec<_> = input.streams().map(|stream| stream.time_base()).collect();
    for stream in input.streams() {
        let index = stream.index();
        if Some(index) == replace
            && let Some(captions) = &captions
        {
            copy_stream(&mut output, &stream, captions.parameters.clone())?;
        } else if !in_place
            && let Some(format) = SubtitleFormat::from_codec(stream.parameters().id())
            && !container.formats().contains(&format)
        {
            let compatible = if container == Container::Matroska {
                SubtitleFormat::Srt
            } else {
                container.formats()[0]
            };
            let (project, imported) = extract_from(format::input(&source)?, &source, index, format)
                .with_context(|| format!("Read existing subtitle track {index} for conversion"))?;
            let mut converted = Captions::prepare(&project, compatible, true)
                .with_context(|| format!("Convert existing subtitle track {index}"))?;
            copy_stream(&mut output, &stream, converted.parameters.clone())?;
            formats::note(
                &mut warnings,
                "Existing subtitle tracks were converted to fit the destination",
            );
            for warning in imported.into_iter().chain(converted.warnings.drain(..)) {
                formats::note(&mut warnings, warning);
            }
            rewritten.insert(index, converted);
        } else {
            copy_stream(&mut output, &stream, stream.parameters())?;
        }
    }
    if let Some(captions) = captions {
        let index = if let Some(index) = replace {
            index
        } else {
            let mut stream = output.add_stream(codec::encoder::find(codec::Id::None))?;
            stream.set_parameters(captions.parameters.clone());
            stream.set_time_base(captions.time_base);
            let index = stream.index();
            if let Some(metadata) = new_metadata {
                metadata_edit = Some((index, metadata));
            }
            index
        };
        rewritten.insert(index, captions);
    }
    if let Some(audio) = &mut audio {
        let stream = audio
            .input
            .stream(audio.input_index)
            .context("The audio source track disappeared")?;
        let index = copy_stream(&mut output, &stream, stream.parameters())?;
        audio.output_index = index;
        if let Some(metadata) = new_metadata {
            metadata_edit = Some((index, metadata));
        }
    }
    if let Some((index, metadata)) = metadata_edit {
        set_track_metadata(&mut output, index, container, metadata)?;
    }
    if matches!(container, Container::Mp4 | Container::Mov) {
        for mut stream in output
            .streams_mut()
            .filter(|stream| stream.parameters().medium() == ff::media::Type::Subtitle)
        {
            let metadata = stream.metadata();
            if let Some(title) = metadata.get("title") {
                let mut normalized = ff::Dictionary::new();
                for (key, value) in metadata
                    .iter()
                    .filter(|(key, _)| !key.eq_ignore_ascii_case("title"))
                {
                    normalized.set(key, value);
                }
                normalized.set("handler_name", title);
                stream.set_metadata(normalized);
            }
        }
    }
    copy_metadata(&input, &mut output)?;
    let mut options = ff::Dictionary::new();
    if matches!(container, Container::Matroska | Container::WebM) {
        options.set("default_mode", "passthrough");
    }
    output
        .write_header_with(options)
        .map(|_| ())
        .with_context(|| {
            format!(
                "Write .{} header. The destination must support the source streams",
                container.extension()
            )
        })?;
    let output_bases: Vec<_> = output.streams().map(|stream| stream.time_base()).collect();
    let start = origin(&input);
    let rewritten_indices: Vec<_> = (0..input_bases.len())
        .map(|index| rewritten.contains_key(&index))
        .collect();
    let mut flush = |output: &mut format::context::Output, until: i64| -> Result<()> {
        for (&index, captions) in &mut rewritten {
            let to = output_bases[index];
            let offset = start.rescale(MICROSECONDS, to);
            while captions
                .packets
                .front()
                .is_some_and(|packet| timestamp_us(packet, captions.time_base) <= until)
            {
                let mut packet = captions.packets.pop_front().unwrap();
                write_packet(output, &mut packet, index, captions.time_base, to, offset)?;
            }
        }
        if let Some(audio) = &mut audio {
            audio.flush(output, output_bases[audio.output_index], start, until)?;
        }
        Ok(())
    };
    while let Some(mut packet) = read_packet(&mut input)? {
        let stream = packet.stream();
        if rewritten_indices[stream] {
            continue;
        }
        if let Some(timestamp) = packet.dts().or_else(|| packet.pts()) {
            let until = timestamp
                .rescale(input_bases[stream], MICROSECONDS)
                .saturating_sub(start);
            flush(&mut output, until)?;
        }
        write_packet(
            &mut output,
            &mut packet,
            stream,
            input_bases[stream],
            output_bases[stream],
            0,
        )?;
    }
    flush(&mut output, i64::MAX)?;
    output
        .write_trailer()
        .context("Finalize embedded subtitle export")?;
    drop(output);
    drop(input);
    if let Some(original) = &original {
        temp.as_file().set_permissions(original.permissions())?;
    }
    temp.as_file().sync_all()?;
    if let Some(original) = &original {
        ensure!(
            same_file_version(original, &fs::metadata(&source)?),
            "The media changed while saving. Reopen it and try again."
        );
    }
    temp.persist(destination)
        .map_err(|error| destination_write_error(error.error, parent))?;
    Ok(warnings)
}

fn set_track_metadata(
    output: &mut format::context::Output,
    index: usize,
    container: Container,
    metadata: &TrackMetadata,
) -> Result<()> {
    use ff::format::stream::Disposition;
    let medium = output
        .stream(index)
        .context("The track disappeared")?
        .parameters()
        .medium();
    for mut stream in output
        .streams_mut()
        .filter(|stream| stream.parameters().medium() == medium)
    {
        let mut flags = stream.disposition();
        if stream.index() == index {
            let mut dictionary = ff::Dictionary::new();
            for (key, value) in stream.metadata().iter().filter(|(key, _)| {
                !["title", "handler_name", "language"]
                    .iter()
                    .any(|excluded| key.eq_ignore_ascii_case(excluded))
            }) {
                dictionary.set(key, value);
            }
            if !metadata.title.trim().is_empty() {
                let key = if matches!(container, Container::Mp4 | Container::Mov) {
                    "handler_name"
                } else {
                    "title"
                };
                dictionary.set(key, metadata.title.trim());
            }
            if !metadata.language.is_empty() {
                dictionary.set("language", &metadata.language.to_ascii_lowercase());
            }
            stream.set_metadata(dictionary);
            flags.set(Disposition::DEFAULT, metadata.default);
            flags.set(Disposition::FORCED, metadata.forced);
        } else if metadata.default {
            flags.remove(Disposition::DEFAULT);
        }
        // SAFETY: The muxer owns this writable output stream.
        unsafe {
            (*stream.as_mut_ptr()).disposition = flags.bits();
        }
    }
    Ok(())
}

struct AudioAttachment {
    input: format::context::Input,
    input_index: usize,
    output_index: usize,
    time_base: Rational,
    origin: i64,
    next: Option<ff::Packet>,
}

impl AudioAttachment {
    fn open(path: &Path) -> Result<Self> {
        let input =
            format::input(path).with_context(|| format!("Open audio from {}", path.display()))?;
        let stream = input
            .streams()
            .best(ff::media::Type::Audio)
            .context("The selected file has no audio track")?;
        let (input_index, time_base) = (stream.index(), stream.time_base());
        let origin = origin(&input);
        let mut audio = Self {
            input,
            input_index,
            output_index: 0,
            time_base,
            origin,
            next: None,
        };
        audio.advance()?;
        ensure!(
            audio.next.is_some(),
            "The selected audio track contains no packets"
        );
        Ok(audio)
    }

    fn advance(&mut self) -> Result<()> {
        self.next = None;
        while let Some(packet) = read_packet(&mut self.input)? {
            if packet.stream() == self.input_index {
                self.next = Some(packet);
                break;
            }
        }
        Ok(())
    }

    fn flush(
        &mut self,
        output: &mut format::context::Output,
        to: Rational,
        start: i64,
        until: i64,
    ) -> Result<()> {
        let offset = start.saturating_sub(self.origin).rescale(MICROSECONDS, to);
        while self.next.as_ref().is_some_and(|packet| {
            timestamp_us(packet, self.time_base).saturating_sub(self.origin) <= until
        }) {
            let mut packet = self.next.take().unwrap();
            write_packet(
                output,
                &mut packet,
                self.output_index,
                self.time_base,
                to,
                offset,
            )?;
            self.advance()?;
        }
        Ok(())
    }
}

fn same_file_version(original: &fs::Metadata, current: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (original.dev(), original.ino()) != (current.dev(), current.ino()) {
            return false;
        }
    }
    original.len() == current.len() && original.modified().ok() == current.modified().ok()
}

pub(crate) fn read_packet(input: &mut format::context::Input) -> Result<Option<ff::Packet>> {
    let mut packet = ff::Packet::empty();
    match packet.read(input) {
        Ok(()) => Ok(Some(packet)),
        Err(ff::Error::Eof) => Ok(None),
        Err(error) => Err(error).context("Read media packet"),
    }
}

pub(crate) fn origin(input: &format::context::Input) -> i64 {
    // SAFETY: The input owns a live AVFormatContext.
    let time = unsafe { (*input.as_ptr()).start_time };
    if time == ff::ffi::AV_NOPTS_VALUE {
        0
    } else {
        time
    }
}

fn timestamp_us(packet: &ff::Packet, time_base: Rational) -> i64 {
    packet
        .dts()
        .or_else(|| packet.pts())
        .unwrap_or(0)
        .rescale(time_base, MICROSECONDS)
}

pub(crate) fn copy_stream(
    output: &mut format::context::Output,
    source: &format::stream::Stream<'_>,
    parameters: codec::Parameters,
) -> Result<usize> {
    let mut stream = output.add_stream(codec::encoder::find(codec::Id::None))?;
    stream.set_parameters(parameters);
    stream.set_time_base(source.time_base());
    stream.set_metadata(source.metadata().to_owned());
    // SAFETY: The output owns the writable parameters and disposition.
    unsafe {
        (*stream.parameters().as_mut_ptr()).codec_tag = 0;
        (*stream.as_mut_ptr()).disposition = source.disposition().bits();
    }
    Ok(stream.index())
}

pub(crate) fn copy_metadata(
    input: &format::context::Input,
    output: &mut format::context::Output,
) -> Result<()> {
    output.set_metadata(input.metadata().to_owned());
    for chapter in input.chapters() {
        let title = chapter.metadata().get("title").unwrap_or("").to_owned();
        let mut to = output.add_chapter(
            chapter.id(),
            chapter.time_base(),
            chapter.start(),
            chapter.end(),
            title,
        )?;
        for (key, value) in chapter.metadata().iter() {
            to.set_metadata(key, value);
        }
    }
    Ok(())
}

pub(crate) fn write_packet(
    output: &mut format::context::Output,
    packet: &mut ff::Packet,
    index: usize,
    from: Rational,
    to: Rational,
    offset: i64,
) -> Result<()> {
    packet.rescale_ts(from, to);
    if offset != 0 {
        packet.set_pts(packet.pts().map(|pts| pts.saturating_add(offset)));
        packet.set_dts(packet.dts().map(|dts| dts.saturating_add(offset)));
    }
    packet.set_position(-1);
    packet.set_stream(index);
    packet
        .write_interleaved(output)
        .context("Write media packet")?;
    Ok(())
}

pub fn convert_extract(path: &Path, index: usize, output: &Path) -> Result<Vec<&'static str>> {
    let (mut project, mut warnings) = extract(path, index)?;
    let format = Format::from_path(output)?;
    if let Some(size) = crate::media::probe_video_size(path)? {
        project = formats::for_video_canvas(&project, size).into_owned();
    }
    if format != Format::Project {
        project.media = None;
    }
    warnings.extend(formats::write(&project, output)?);
    Ok(warnings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_destination_access_errors_offer_a_copy() {
        let directory = Path::new("media-folder");
        for kind in [
            io::ErrorKind::PermissionDenied,
            io::ErrorKind::ReadOnlyFilesystem,
        ] {
            let error = destination_write_error(kind.into(), directory);
            assert!(error.is::<DestinationNotWritable>());
            assert!(error.to_string().contains("media-folder"));
        }
        let error = destination_write_error(io::ErrorKind::StorageFull.into(), directory);
        assert!(!error.is::<DestinationNotWritable>());
    }

    #[test]
    fn append_and_replace_keep_other_streams() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("media.mkv");
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/damaged-eac3.mka"),
            &source,
        )?;
        assert!(tracks(&source)?.is_empty());
        let mut project = Project::default();
        project.add(0.25, 1.0, "First");
        append(
            &source,
            &project,
            Some(SubtitleFormat::Srt),
            &TrackMetadata {
                title: "Dialogue".into(),
                ..TrackMetadata::default()
            },
        )?;
        let external = dir.path().join("another.srt");
        fs::write(&external, "1\n00:00:00,250 --> 00:00:01,000\nSecond\n")?;
        append_file(
            &source,
            None,
            &external,
            &TrackMetadata {
                title: "Commentary".into(),
                ..TrackMetadata::default()
            },
        )?;
        let tracks = tracks(&source)?;
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].metadata.title, "Dialogue");
        assert_eq!(tracks[1].metadata.title, "Commentary");
        project.cues[0].text = "Edited".into();
        replace(&source, tracks[0].index, &project, None)?;
        assert_eq!(extract(&source, tracks[0].index)?.0.cues[0].text, "Edited");
        assert_eq!(extract(&source, tracks[1].index)?.0.cues[0].text, "Second");
        assert_eq!(
            open(&source)?
                .streams()
                .best(ff::media::Type::Audio)
                .unwrap()
                .parameters()
                .id(),
            codec::Id::EAC3
        );
        Ok(())
    }
    #[test]
    fn audio_attachment_metadata_and_subtitles_survive_export() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("media.mkv");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/damaged-eac3.mka");
        fs::copy(&fixture, &source)?;
        let mut project = Project::default();
        project.add(0.25, 1.0, "Dialogue");
        append(
            &source,
            &project,
            Some(SubtitleFormat::Srt),
            &TrackMetadata::default(),
        )?;

        let commentary = TrackMetadata {
            title: "Commentary".into(),
            language: "jpn".into(),
            default: true,
            forced: false,
        };
        append_audio(&source, None, &fixture, &commentary)?;
        let audio = audio_tracks(&open(&source)?);
        assert_eq!(audio.len(), 2);
        assert_eq!(audio[1].metadata, commentary);
        assert!(!audio[0].metadata.default);
        let subtitle = tracks(&source)?.remove(0);
        let preferred = TrackMetadata {
            title: "Dialogue".into(),
            language: "eng".into(),
            default: true,
            forced: true,
        };
        update_metadata(&source, None, subtitle.index, &preferred)?;
        assert_eq!(tracks(&source)?[0].metadata, preferred);
        assert_eq!(extract(&source, subtitle.index)?.0.cues[0].text, "Dialogue");

        let output = dir.path().join("export.mkv");
        export(
            &source,
            &output,
            &project,
            Some(SubtitleFormat::Srt),
            &TrackMetadata::default(),
        )?;
        let exported_audio = audio_tracks(&open(&output)?);
        assert_eq!(exported_audio.len(), 2);
        assert_eq!(exported_audio[1].metadata, commentary);
        assert_eq!(tracks(&output)?.len(), 2);
        assert_eq!(tracks(&output)?[0].metadata, preferred);
        Ok(())
    }
}
