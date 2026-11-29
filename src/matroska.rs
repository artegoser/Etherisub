use std::fs;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use clap::ValueEnum;
use ff::{Rational, Rescale, codec, format};
use ffmpeg_next as ff;

use crate::formats::{self, Format};
use crate::model::Project;

const MICROSECONDS: Rational = Rational(1, 1_000_000);

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum SubtitleFormat {
    Ass,
    Srt,
    Vtt,
}

impl SubtitleFormat {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ass => "ASS",
            Self::Srt => "SubRip",
            Self::Vtt => "WebVTT",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Ass => "ass",
            Self::Srt => "srt",
            Self::Vtt => "vtt",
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

pub fn is_mkv(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mkv"))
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
                title: metadata.get("title").map(str::to_owned),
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
    ensure!(is_mkv(path), "Choose a Matroska (.mkv) file");
    let input = format::input(path).with_context(|| format!("Open {}", path.display()))?;
    ensure!(
        input
            .format()
            .name()
            .split(',')
            .any(|name| name == "matroska"),
        "The file is not Matroska"
    );
    Ok(input)
}

pub fn extract(path: &Path, index: usize) -> Result<(Project, Vec<&'static str>)> {
    ff::init()?;
    let mut input = open(path)?;
    let track = inspect(&input)
        .into_iter()
        .find(|track| track.index == index)
        .context("That stream is not an editable text subtitle track")?;
    let temp = tempfile::tempdir()?;
    let subtitle = temp
        .path()
        .join(format!("track.{}", track.format.extension()));
    let mut output = format::output_as(&subtitle, track.format.muxer())?;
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
    destination: Option<SubtitleFormat>,
) -> Result<Vec<&'static str>> {
    ff::init()?;
    let path = path.canonicalize()?;
    let original = fs::metadata(&path)?;
    let mut input = open(&path)?;
    let track = inspect(&input)
        .into_iter()
        .find(|track| track.index == index)
        .context("That stream is not an editable text subtitle track")?;
    let chosen = destination.unwrap_or(track.format);
    let scratch = tempfile::tempdir()?;
    let subtitle = scratch.path().join(format!("track.{}", chosen.extension()));
    let mut captions = project.clone();
    captions.media = None;
    let empty = captions.cues.is_empty();
    if empty {
        captions.add(0.0, 1.0, "Subtitle stream");
    }
    let warnings = formats::write(&captions, &subtitle)?;
    let mut new_input = format::input(&subtitle).context("Read the replacement subtitle track")?;
    let source = new_input
        .streams()
        .best(ff::media::Type::Subtitle)
        .context("No replacement subtitle stream")?;
    let new_stream_index = source.index();
    let new_time_base = source.time_base();

    let temp = tempfile::NamedTempFile::new_in(path.parent().context("No parent directory")?)?;
    let mut output =
        format::output_as(temp.path(), "matroska").context("Create the remuxed MKV")?;
    let input_bases: Vec<_> = input.streams().map(|stream| stream.time_base()).collect();
    for stream in input.streams() {
        let parameters = if stream.index() == index {
            source.parameters()
        } else {
            stream.parameters()
        };
        copy_stream(&mut output, &stream, parameters)?;
    }
    copy_metadata(&input, &mut output)?;
    output.write_header().context("Write Matroska header")?;
    let output_bases: Vec<_> = output.streams().map(|stream| stream.time_base()).collect();
    let start = origin(&input);
    let offset = start.rescale(MICROSECONDS, output_bases[index]);
    let next_subtitle = |source: &mut format::context::Input| -> Result<Option<ff::Packet>> {
        while let Some(packet) = read_packet(source)? {
            if packet.stream() == new_stream_index {
                return Ok(Some(packet));
            }
        }
        Ok(None)
    };
    let mut next = if empty {
        None
    } else {
        next_subtitle(&mut new_input)?
    };
    while let Some(mut packet) = read_packet(&mut input)? {
        let stream = packet.stream();
        if stream == index {
            continue;
        }
        if let Some(timestamp) = packet.dts().or_else(|| packet.pts()) {
            let until = timestamp
                .rescale(input_bases[stream], MICROSECONDS)
                .saturating_sub(start);
            while next
                .as_ref()
                .is_some_and(|packet| timestamp_us(packet, new_time_base) <= until)
            {
                write_packet(
                    &mut output,
                    &mut next.take().unwrap(),
                    index,
                    new_time_base,
                    output_bases[index],
                    offset,
                )?;
                next = next_subtitle(&mut new_input)?;
            }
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
    while let Some(mut packet) = next {
        write_packet(
            &mut output,
            &mut packet,
            index,
            new_time_base,
            output_bases[index],
            offset,
        )?;
        next = next_subtitle(&mut new_input)?;
    }
    output.write_trailer().context("Finalize remuxed MKV")?;
    drop(output);
    drop(input);
    temp.as_file().set_permissions(original.permissions())?;
    temp.as_file().sync_all()?;
    let current = fs::metadata(&path)?;
    ensure!(
        same_file_version(&original, &current),
        "The MKV changed while saving. Reopen it and try again."
    );
    temp.persist(&path)
        .with_context(|| format!("Replace {}", path.display()))?;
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
