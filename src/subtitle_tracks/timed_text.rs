use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use ff::{Rational, Rescale, codec, format};
use ffmpeg_next as ff;

use crate::formats::{self, Format};
use crate::model::Project;

use super::{Captions, MICROSECONDS, origin, read_packet};

const MILLISECONDS: Rational = Rational(1, 1_000);

pub(super) fn prepare(project: &Project, replacing: bool) -> Result<Captions> {
    let mut changes = BTreeMap::<i64, (Vec<usize>, Vec<usize>)>::new();
    let mut lines = Vec::new();
    let mut warnings = Vec::new();
    // Use the shared plain export checks for typography, positioning, and drawings.
    warnings.extend(
        formats::encode(project, Format::Srt, &mut std::io::sink())?
            .into_iter()
            .filter(|warning| !warning.starts_with("The media reference")),
    );
    if project.cues.iter().any(|cue| {
        cue.bold || cue.italic || cue.underline || cue.strike || !cue.layout.actor.is_empty()
    }) {
        formats::note(
            &mut warnings,
            "Timed Text export stores plain text without speaker names or styling",
        );
    }
    for cue in project.sorted() {
        let text = crate::formats::ass::drawing::without_drawings(cue);
        if text.trim().is_empty() {
            continue;
        }
        let start = (cue.start * 1_000.0).round() as i64;
        let end = ((cue.end * 1_000.0).round() as i64).max(start.saturating_add(1));
        ensure!(
            end > start,
            "A subtitle timestamp exceeds the container's range"
        );
        let index = lines.len();
        changes.entry(start).or_default().0.push(index);
        changes.entry(end).or_default().1.push(index);
        lines.push(text);
    }
    ensure!(
        !lines.is_empty() || replacing,
        "Add at least one text subtitle cue"
    );
    let mut packets = VecDeque::new();
    let mut active = BTreeSet::new();
    let mut boundaries = changes.into_iter().peekable();
    while let Some((start, (begin, end))) = boundaries.next() {
        for index in end {
            active.remove(&index);
        }
        active.extend(begin);
        let Some((next, _)) = boundaries.peek() else {
            break;
        };
        if active.is_empty() {
            continue;
        }
        if active.len() > 1 {
            formats::note(
                &mut warnings,
                "Overlapping cues were combined in the Timed Text track",
            );
        }
        let text = active
            .iter()
            .map(|&index| lines[index].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let length =
            u16::try_from(text.len()).context("A Timed Text sample exceeds 65535 bytes")?;
        let mut bytes = length.to_be_bytes().to_vec();
        bytes.extend(text.as_bytes());
        let mut packet = ff::Packet::copy(&bytes);
        packet.set_pts(Some(start));
        packet.set_dts(Some(start));
        packet.set_duration(next - start);
        packet.set_flags(ff::packet::Flags::KEY);
        packets.push_back(packet);
    }
    let mut parameters = codec::Parameters::new();
    parameters.set_medium(ff::media::Type::Subtitle);
    parameters.set_id(codec::Id::MOV_TEXT);
    Ok(Captions {
        parameters,
        time_base: MILLISECONDS,
        packets,
        warnings,
    })
}

pub(super) fn extract(
    input: &mut format::context::Input,
    path: &Path,
    index: usize,
) -> Result<(Project, Vec<&'static str>)> {
    let base = input
        .stream(index)
        .context("Subtitle stream disappeared")?
        .time_base();
    let start = origin(input).rescale(MICROSECONDS, base);
    let seconds = f64::from(base);
    let mut project = Project::default();
    let mut warnings = Vec::new();
    while let Some(packet) = read_packet(input)? {
        if packet.stream() != index {
            continue;
        }
        let Some((length, payload)) = packet
            .data()
            .and_then(|bytes| bytes.split_first_chunk::<2>())
        else {
            continue;
        };
        let length = u16::from_be_bytes(*length) as usize;
        let Some(text) = payload.get(..length) else {
            anyhow::bail!("Truncated Timed Text sample");
        };
        if text.is_empty() {
            continue;
        }
        if payload.len() > length {
            formats::note(
                &mut warnings,
                "Timed Text formatting was imported as plain text",
            );
        }
        let text = if let Some(utf16) = text.strip_prefix(&[0xFE, 0xFF]) {
            String::from_utf16_lossy(
                &utf16
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .copied()
                    .map(u16::from_be_bytes)
                    .collect::<Vec<_>>(),
            )
        } else if let Some(utf16) = text.strip_prefix(&[0xFF, 0xFE]) {
            String::from_utf16_lossy(
                &utf16
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .copied()
                    .map(u16::from_le_bytes)
                    .collect::<Vec<_>>(),
            )
        } else {
            String::from_utf8_lossy(text.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(text))
                .into_owned()
        };
        let Some(timestamp) = packet.pts().or_else(|| packet.dts()) else {
            continue;
        };
        let timestamp = timestamp.saturating_sub(start);
        let at = (timestamp as f64 * seconds).max(0.0);
        let end = timestamp.saturating_add(packet.duration()) as f64 * seconds;
        if end > at {
            project.add(at, end, text);
        }
    }
    project.media = Some(path.canonicalize()?);
    project.validate()?;
    Ok((project, warnings))
}

#[cfg(test)]
mod tests {
    use super::{Project, prepare};

    #[test]
    fn overlapping_cues_become_non_overlapping_unicode_samples() {
        let mut project = Project::default();
        project.add(0.25, 1.5, "Привет");
        project.add(1.0, 2.0, "World");
        let captions = prepare(&project, false).unwrap();
        let samples: Vec<_> = captions
            .packets
            .iter()
            .map(|packet| {
                let bytes = packet.data().unwrap();
                assert_eq!(
                    u16::from_be_bytes([bytes[0], bytes[1]]) as usize,
                    bytes.len() - 2
                );
                (
                    packet.pts().unwrap(),
                    packet.duration(),
                    std::str::from_utf8(&bytes[2..]).unwrap(),
                )
            })
            .collect();
        assert_eq!(
            samples,
            [
                (250, 750, "Привет"),
                (1000, 500, "Привет\nWorld"),
                (1500, 500, "World")
            ]
        );
    }
}
