use std::path::Path;

use anyhow::{Context, Result};
use ffmpeg_next as ff;

use super::{Control, Input, VideoReader};
use crate::model::FrameGrid;
use crate::subtitle_tracks::read_packet;

pub(super) fn read(path: &Path, control: &Control, selected: Option<usize>) -> Result<FrameGrid> {
    let mut input = Input::open_selected(path, selected)?;
    if let Some(frames) = packet_index(&mut input, control)? {
        return Ok(frames);
    }
    // Codecs with hidden frames, multiple frames per packet, or missing PTS
    // need the decoder's display timestamps. There is no pixel readback here.
    let mut input = Input::open_selected(path, selected)?;
    let fps = input.info.fps;
    let mut reader = VideoReader::open(&mut input, false)?;
    let mut starts = Vec::new();
    let mut end = 0.0_f64;
    while !control.stopped()
        && let Some(frame) = reader.next()?
    {
        starts.push(frame.pts.max(0.0));
        if let Some(decoded) = frame.decoded {
            end = end.max(frame.pts + decoded.duration() as f64 * reader.time_base);
        }
    }
    Ok(FrameGrid::new(starts, end, fps))
}

fn packet_index(input: &mut Input, control: &Control) -> Result<Option<FrameGrid>> {
    use ff::codec::Id;
    let stream = input
        .container
        .stream(input.info.selected_video.context("No video stream")?)
        .context("Find the video stream")?;
    // These container/codec combinations store one displayed picture per
    // dated packet. Sorting PTS restores presentation order for B-frames.
    let indexed_container = input
        .container
        .format()
        .name()
        .split(',')
        .any(|name| matches!(name, "matroska" | "mov"));
    if !indexed_container
        || !matches!(
            stream.parameters().id(),
            Id::H264 | Id::HEVC | Id::MPEG4 | Id::PRORES | Id::DNXHD | Id::FFV1 | Id::MJPEG
        )
    {
        return Ok(None);
    }
    let index = stream.index();
    let time_base = f64::from(stream.time_base());
    let count = stream.frames();
    let mut starts = Vec::new();
    let mut end = 0.0_f64;
    while !control.stopped()
        && let Some(packet) = read_packet(&mut input.container)?
    {
        if packet.stream() != index {
            continue;
        }
        // SAFETY: The packet remains live while its flags are read.
        let flags = unsafe { (*ff::codec::packet::Ref::as_ptr(&packet)).flags };
        if flags & ff::ffi::AV_PKT_FLAG_DISCARD != 0 {
            continue;
        }
        let Some(pts) = packet.pts() else {
            return Ok(None);
        };
        let start = pts as f64 * time_base - input.origin;
        starts.push(start.max(0.0));
        end = end.max(start + packet.duration() as f64 * time_base);
    }
    if !control.stopped() && count > 0 && count as usize != starts.len() {
        return Ok(None);
    }
    Ok(Some(FrameGrid::new(starts, end, input.info.fps)))
}
