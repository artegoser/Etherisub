mod timed_text;

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::{fs, io};

use anyhow::{Context, Result, ensure};
use clap::ValueEnum;
use ff::{Rational, Rescale, codec, format};
use ffmpeg_next as ff;

use crate::formats::{self, Format};
use crate::model::Project;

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

#[derive(Clone, Debug)]
pub struct Track {
    pub index: usize,
    pub format: SubtitleFormat,
    pub language: Option<String>,
    pub title: Option<String>,
}

impl Track {
    pub fn label(&self) -> String {
        let mut name = format!("Track {} · {}", self.index, self.format.label());
        for detail in [self.language.as_deref(), self.title.as_deref()]
            .into_iter()
            .flatten()
        {
            name.push_str(" · ");
            name.push_str(detail);
        }
        name
    }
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
            let metadata = stream.metadata();
            Some(Track {
                index: stream.index(),
                format,
                language: metadata.get("language").map(str::to_owned),
                title: metadata
                    .get("title")
                    .or_else(|| {
                        metadata.get("handler_name").filter(|name| {
                            !matches!(*name, "SubtitleHandler" | "Subtitle Media Handler")
                        })
                    })
                    .map(str::to_owned),
            })
        })
        .collect()
}

#[derive(Clone, Debug)]
pub struct Font {
    pub filename: String,
    pub data: Arc<[u8]>,
}

pub fn fonts(input: &format::context::Input) -> Vec<Font> {
    input
        .streams()
        .filter_map(|stream| {
            let parameters = stream.parameters();
            if !matches!(parameters.id(), codec::Id::TTF | codec::Id::OTF) {
                return None;
            }
            let filename = stream.metadata().get("filename")?.to_owned();
            // SAFETY: The attachment is owned by this live input and copied before it closes.
            let data = unsafe {
                let raw = &*parameters.as_ptr();
                if raw.extradata.is_null() || raw.extradata_size <= 0 {
                    return None;
                }
                Arc::from(std::slice::from_raw_parts(
                    raw.extradata,
                    raw.extradata_size as usize,
                ))
            };
            Some(Font { filename, data })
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
    remux(path, path, project, TrackEdit::Replace { index, format })
}

pub fn append(
    path: &Path,
    project: &Project,
    format: Option<SubtitleFormat>,
    title: Option<&str>,
) -> Result<Vec<&'static str>> {
    remux(path, path, project, TrackEdit::Add { format, title })
}

pub fn export(
    source: &Path,
    output: &Path,
    project: &Project,
    format: Option<SubtitleFormat>,
    title: Option<&str>,
) -> Result<Vec<&'static str>> {
    ensure!(
        output.canonicalize().ok().as_deref() != Some(source.canonicalize()?.as_path()),
        "Choose a new file to export, or add a track to the current media"
    );
    remux(source, output, project, TrackEdit::Add { format, title })
}

enum TrackEdit<'a> {
    Replace {
        index: usize,
        format: Option<SubtitleFormat>,
    },
    Add {
        format: Option<SubtitleFormat>,
        title: Option<&'a str>,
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
                && captions.cues.iter().all(|cue| {
                    crate::formats::ass_drawing::without_drawings(cue)
                        .trim()
                        .is_empty()
                }));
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
    destination: &Path,
    project: &Project,
    edit: TrackEdit<'_>,
) -> Result<Vec<&'static str>> {
    ff::init()?;
    project.validate()?;
    let in_place = source == destination;
    let source = source.canonicalize()?;
    let destination = if in_place {
        source.as_path()
    } else {
        destination
    };
    let original = in_place.then(|| fs::metadata(&source)).transpose()?;
    let container = Container::from_path(destination)
        .context("Choose an MKV, MP4, MOV, or WebM destination")?;
    let mut input = if in_place {
        open(&source)?
    } else {
        format::input(&source)?
    };
    let (replace, chosen, title) = match edit {
        TrackEdit::Replace { index, format } => {
            let track = inspect(&input)
                .into_iter()
                .find(|track| track.index == index)
                .context("That stream is not an editable text subtitle track")?;
            (Some(index), format.unwrap_or(track.format), None)
        }
        TrackEdit::Add { format, title } => (None, format.unwrap_or(container.formats()[0]), title),
    };
    ensure!(
        container.formats().contains(&chosen),
        "{} subtitles are unsupported in .{} containers",
        chosen.label(),
        container.extension()
    );
    let mut captions = Captions::prepare(project, chosen, replace.is_some())?;
    let mut warnings = std::mem::take(&mut captions.warnings);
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
        if Some(index) == replace {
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
    let index = if let Some(index) = replace {
        index
    } else {
        let mut stream = output.add_stream(codec::encoder::find(codec::Id::None))?;
        stream.set_parameters(captions.parameters.clone());
        stream.set_time_base(captions.time_base);
        if let Some(title) = title.filter(|title| !title.is_empty() && !title.contains('\0')) {
            let mut metadata = ff::Dictionary::new();
            if matches!(container, Container::Mp4 | Container::Mov) {
                metadata.set("handler_name", title);
            } else {
                metadata.set("title", title);
            }
            stream.set_metadata(metadata);
        }
        stream.index()
    };
    rewritten.insert(index, captions);
    if matches!(container, Container::Mp4 | Container::Mov) {
        for mut stream in output
            .streams_mut()
            .filter(|stream| stream.parameters().medium() == ff::media::Type::Subtitle)
        {
            let metadata = stream.metadata();
            if let Some(title) = metadata.get("title") {
                let mut normalized = ff::Dictionary::new();
                for (key, value) in metadata.iter().filter(|(key, _)| *key != "title") {
                    normalized.set(key, value);
                }
                normalized.set("handler_name", title);
                stream.set_metadata(normalized);
            }
        }
    }
    copy_metadata(&input, &mut output)?;
    output.write_header().with_context(|| {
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
    if Format::from_path(output)? != Format::Project {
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
            Some("Dialogue"),
        )?;
        project.cues[0].text = "Second".into();
        append(
            &source,
            &project,
            Some(SubtitleFormat::Srt),
            Some("Commentary"),
        )?;
        let tracks = tracks(&source)?;
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].title.as_deref(), Some("Dialogue"));
        assert_eq!(tracks[1].title.as_deref(), Some("Commentary"));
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
}
