use super::*;
use track_sync::Method;

#[derive(Debug)]
pub(crate) enum Estimate {
    Reference,
    Offset(i32),
    Uncertain,
    Failed(String),
}

#[derive(Clone)]
pub(crate) struct Source {
    path: PathBuf,
    metadata: fs::Metadata,
}

impl Source {
    pub fn capture(path: &Path) -> Result<Self> {
        let path = path.canonicalize().context("Find source media")?;
        let metadata = fs::metadata(&path)?;
        Ok(Self { path, metadata })
    }

    pub fn align_cues(
        &self,
        reference: usize,
        cues: Vec<(f64, f64)>,
        method: Method,
    ) -> Result<track_sync::Alignment> {
        self.check_source()?;
        let audio = crate::media::audio_activity(&self.path, reference, method)?;
        let alignment = audio
            .align_sections(cues)
            .context("No reliable match. Try another audio track or enter an offset.")?;
        self.check_source()?;
        Ok(alignment)
    }

    fn check_source(&self) -> Result<()> {
        ensure!(
            same_file_version(&self.metadata, &fs::metadata(&self.path)?),
            "The source media changed. Reopen track timing."
        );
        Ok(())
    }
}

pub(crate) fn analyze(
    source: &Source,
    reference: usize,
    method: Method,
) -> Result<BTreeMap<usize, Estimate>> {
    ff::init()?;
    source.check_source()?;
    let input = open(&source.path)?;
    let audio = audio_tracks(&input);
    ensure!(
        audio.iter().any(|track| track.index == reference),
        "Choose a reference audio track"
    );
    let reference_audio = crate::media::audio_activity(&source.path, reference, method)
        .context("Read reference audio")?;
    let mut tracks = BTreeMap::new();
    for track in audio {
        let estimate = if track.index == reference {
            Estimate::Reference
        } else {
            match crate::media::audio_activity(&source.path, track.index, method) {
                Ok(audio) => estimate(reference_audio.align_audio(&audio)),
                Err(error) => Estimate::Failed(format!("{error:#}")),
            }
        };
        tracks.insert(track.index, estimate);
    }
    for track in inspect(&input) {
        let result = match extract(&source.path, track.index) {
            Ok((project, _)) => {
                let cues = project
                    .cues
                    .iter()
                    .filter(|cue| !cue.is_drawing() && !cue.text.trim().is_empty())
                    .map(|cue| (cue.start, cue.end));
                estimate(reference_audio.align_subtitles(cues))
            }
            Err(error) => Estimate::Failed(format!("{error:#}")),
        };
        tracks.insert(track.index, result);
    }
    source.check_source()?;
    Ok(tracks)
}

fn estimate(offset: Option<track_sync::Offset>) -> Estimate {
    offset.map_or(Estimate::Uncertain, |offset| {
        Estimate::Offset(offset.milliseconds())
    })
}

pub(crate) fn export(
    source: &Source,
    offsets: &BTreeMap<usize, i32>,
    destination: &Path,
) -> Result<()> {
    ff::init()?;
    let container = Container::from_path(&source.path).context("Unsupported source container")?;
    ensure!(
        Container::from_path(destination) == Some(container),
        "Use a .{} destination",
        container.extension()
    );
    ensure!(
        destination.canonicalize().ok().as_ref() != Some(&source.path),
        "Choose a different file for the synced copy"
    );
    ensure!(
        offsets.values().any(|&v| v != 0),
        "There are no offsets to apply"
    );
    source.check_source()?;

    let input = open(&source.path)?;
    for &index in offsets.keys() {
        ensure!(
            input.stream(index).is_some_and(|s| matches!(
                s.parameters().medium(),
                ff::media::Type::Audio | ff::media::Type::Subtitle
            )),
            "No audio or subtitle track at index {index}"
        );
    }
    let start = origin(&input);
    let mut shift_groups = BTreeMap::<i32, Vec<usize>>::new();
    let mut subtitles = Vec::new();
    let mut input_bases = Vec::new();
    for stream in input.streams() {
        let index = stream.index();
        let shift = offsets.get(&index).copied().unwrap_or_default();
        shift_groups.entry(shift).or_default().push(index);
        subtitles.push(stream.parameters().medium() == ff::media::Type::Subtitle);
        input_bases.push(stream.time_base());
    }

    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let temp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| destination_write_error(error, parent))?;
    let mut output = format::output_as(temp.path(), container.muxer())?;
    for stream in input.streams() {
        copy_stream(&mut output, &stream, stream.parameters())?;
    }
    copy_metadata(&input, &mut output)?;
    let mut options = ff::Dictionary::new();
    if matches!(container, Container::Matroska | Container::WebM) {
        options.set("default_mode", "passthrough");
    }
    output
        .write_header_with(options)
        .context("Write synced media header")?;
    let output_bases: Vec<_> = output.streams().map(|stream| stream.time_base()).collect();

    // Merge each offset group in adjusted DTS order. Holding one packet per group
    // avoids buffering minutes of video when an audio track needs a large shift.
    let mut readers = Vec::with_capacity(shift_groups.len());
    for (shift, streams) in shift_groups {
        let mut reader = ShiftedInput {
            input: open(&source.path)?,
            streams,
            shift,
            next: None,
        };
        reader.advance(start, &input_bases, &subtitles)?;
        readers.push(reader);
    }
    drop(input);
    let mut written = vec![false; input_bases.len()];
    while let Some((reader, _)) = readers
        .iter_mut()
        .filter_map(|reader| {
            let time = reader.next.as_ref()?.0;
            Some((reader, time))
        })
        .min_by_key(|(_, time)| *time)
    {
        let (_, mut packet) = reader.next.take().unwrap();
        let index = packet.stream();
        written[index] = true;
        write_packet(
            &mut output,
            &mut packet,
            index,
            input_bases[index],
            output_bases[index],
            0,
        )?;
        reader.advance(start, &input_bases, &subtitles)?;
    }
    for (&index, &offset) in offsets {
        ensure!(
            offset == 0 || written[index],
            "Offset would remove every packet of track {index}"
        );
    }
    output.write_trailer().context("Finalize synced copy")?;
    drop(output);
    temp.as_file().sync_all()?;
    source.check_source()?;
    temp.persist(destination)
        .map_err(|error| destination_write_error(error.error, parent))?;
    Ok(())
}

struct ShiftedInput {
    input: format::context::Input,
    streams: Vec<usize>,
    shift: i32,
    next: Option<(i64, ff::Packet)>,
}

impl ShiftedInput {
    fn advance(&mut self, start: i64, bases: &[Rational], subtitles: &[bool]) -> Result<()> {
        while let Some(mut packet) = read_packet(&mut self.input)? {
            let index = packet.stream();
            if !self.streams.contains(&index) {
                continue;
            }
            let base = bases[index];
            if self.shift != 0 {
                let offset = (i64::from(self.shift) * 1000).rescale(MICROSECONDS, base);
                let beginning = start.rescale(MICROSECONDS, base);
                if !shift_packet(&mut packet, offset, beginning, subtitles[index]) {
                    continue;
                }
            }
            self.next = Some((timestamp_us(&packet, base), packet));
            break;
        }
        Ok(())
    }
}

fn shift_packet(packet: &mut ff::Packet, offset: i64, start: i64, subtitle: bool) -> bool {
    let pts = packet.pts().map(|time| time.saturating_add(offset));
    let dts = packet.dts().map(|time| time.saturating_add(offset));
    let Some(time) = pts.or(dts) else { return true };
    if time < start && offset < 0 {
        let remaining = time.saturating_add(packet.duration()).saturating_sub(start);
        if !subtitle || remaining <= 0 {
            return false;
        }
        packet.set_duration(remaining);
        packet.set_pts(Some(start));
        packet.set_dts(Some(start));
    } else {
        packet.set_pts(pts);
        packet.set_dts(dts);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHRASES: [(f64, f64); 6] = [
        (0.8, 1.4),
        (2.1, 4.1),
        (6.2, 6.7),
        (7.7, 9.3),
        (10.4, 12.5),
        (14.2, 15.1),
    ];

    fn wav(path: &Path, delay: f64) -> Result<()> {
        let rate = Method::Subaligner.sample_rate();
        let mut samples = vec![0_i16; 20 * rate as usize];
        for (start, end) in PHRASES {
            let start = ((start + delay) * f64::from(rate)).round() as usize;
            let end = ((end + delay) * f64::from(rate)).round() as usize;
            for (i, sample) in samples[start..end].iter_mut().enumerate() {
                let phase = i as f64 / f64::from(rate) * 440.0 * std::f64::consts::TAU;
                *sample = (phase.sin() * 8000.0) as i16;
            }
        }
        let bytes = (samples.len() * 2) as u32;
        let mut file = Vec::new();
        file.extend(b"RIFF");
        file.extend((bytes + 36).to_le_bytes());
        file.extend(b"WAVEfmt ");
        file.extend(16_u32.to_le_bytes());
        file.extend(1_u16.to_le_bytes());
        file.extend(1_u16.to_le_bytes());
        file.extend(rate.to_le_bytes());
        file.extend((rate * 2).to_le_bytes());
        file.extend(2_u16.to_le_bytes());
        file.extend(16_u16.to_le_bytes());
        file.extend(b"data");
        file.extend(bytes.to_le_bytes());
        file.extend(samples.into_iter().flat_map(i16::to_le_bytes));
        Ok(fs::write(path, file)?)
    }

    #[test]
    fn syncs_audio_and_subtitles_in_a_copy_without_reencoding() -> Result<()> {
        ff::init()?;
        let dir = tempfile::tempdir()?;
        let reference = dir.path().join("reference.wav");
        let delayed = dir.path().join("delayed.wav");
        let source = dir.path().join("media.mkv");
        let destination = dir.path().join("synced.mkv");
        wav(&reference, 0.0)?;
        wav(&delayed, 1.6)?;

        let mut input = format::input(&reference)?;
        let mut output = format::output_as(&source, "matroska")?;
        let stream = input.stream(0).context("Missing test audio stream")?;
        let from = stream.time_base();
        copy_stream(&mut output, &stream, stream.parameters())?;
        output.write_header()?;
        let to = output.stream(0).unwrap().time_base();
        while let Some(mut packet) = read_packet(&mut input)? {
            write_packet(&mut output, &mut packet, 0, from, to, 0)?;
        }
        output.write_trailer()?;
        drop(output);
        append_audio(&source, None, &delayed, &TrackMetadata::default())?;
        let mut captions = Project::default();
        for (start, end) in PHRASES {
            captions.add(start + 0.8, end + 0.8, "Dialogue");
        }
        append(
            &source,
            &captions,
            Some(SubtitleFormat::Srt),
            &TrackMetadata::default(),
        )?;
        let original = fs::read(&source)?;

        let media = Source::capture(&source)?;
        let offsets = BTreeMap::from([(1, 37), (2, -13)]);
        export(&media, &offsets, &destination)?;
        let mut shifted = open(&destination)?;
        let base = shifted.stream(1).unwrap().time_base();
        let packet = loop {
            let packet = read_packet(&mut shifted)?.context("Missing shifted audio")?;
            if packet.stream() == 1 {
                break packet;
            }
        };
        assert_eq!(packet.pts().unwrap().rescale(base, MICROSECONDS), 37_000);
        drop(shifted);
        assert!((extract(&destination, 2)?.0.cues[0].start - 1.587).abs() < 0.001);
        assert!(export(&media, &BTreeMap::from([(1, -30_000)]), &destination).is_err());
        assert!(export(&media, &BTreeMap::from([(999, 13)]), &destination).is_err());

        for method in [Method::Classic, Method::Subaligner] {
            let plan = analyze(&media, 0, method)?;
            assert!(matches!(plan[&1], Estimate::Offset(ms) if (ms + 1600).abs() <= 20));
            assert!(matches!(plan[&2], Estimate::Offset(ms) if (ms + 800).abs() <= 40));
            let offsets = plan
                .iter()
                .filter_map(|(&i, result)| match result {
                    Estimate::Offset(ms) => Some((i, *ms)),
                    _ => None,
                })
                .collect();
            assert!(export(&media, &offsets, &source).is_err());
            export(&media, &offsets, &destination)?;

            let synced = analyze(&Source::capture(&destination)?, 0, method)?;
            assert!(matches!(synced[&1], Estimate::Offset(ms) if ms.abs() <= 20));
            assert!((extract(&destination, 2)?.0.cues[0].start - PHRASES[0].0).abs() <= 0.04);
            assert_eq!(
                open(&destination)?.stream(1).unwrap().parameters().id(),
                codec::Id::PCM_S16LE
            );
            assert_eq!(fs::read(&source)?, original);
        }
        Ok(())
    }
}
