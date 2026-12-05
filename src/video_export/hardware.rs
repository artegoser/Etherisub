use std::ptr;

use anyhow::{Context, Result, ensure};
use ffmpeg_next::{self as ff, ffi as raw};

pub(super) fn vaapi_encoder() -> Option<ff::Codec> {
    cfg!(target_os = "linux")
        .then(|| ff::encoder::find_by_name("h264_vaapi"))
        .flatten()
}

pub(super) fn attach_frames(encoder: &mut ff::encoder::video::Video) -> Result<()> {
    // SAFETY: The unopened encoder takes ownership of the frame context. Its
    // reference keeps the device alive after the temporary reference is released.
    unsafe {
        let mut device = ptr::null_mut();
        check(raw::av_hwdevice_ctx_create(
            &mut device,
            raw::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI,
            ptr::null(),
            ptr::null_mut(),
            0,
        ))
        .context("Open VA-API render device")?;
        let frames = raw::av_hwframe_ctx_alloc(device);
        raw::av_buffer_unref(&mut device);
        ensure!(!frames.is_null(), "Allocate VA-API frame context");

        let context = encoder.as_mut_ptr();
        (*context).hw_frames_ctx = frames;
        let config = (*frames).data.cast::<raw::AVHWFramesContext>();
        (*config).format = raw::AVPixelFormat::AV_PIX_FMT_VAAPI;
        (*config).sw_format = raw::AVPixelFormat::AV_PIX_FMT_NV12;
        (*config).width = (*context).width;
        (*config).height = (*context).height;
        check(raw::av_hwframe_ctx_init(frames)).context("Initialize VA-API frame pool")
    }
}

pub(super) fn upload(
    encoder: &ff::encoder::video::Encoder,
    frame: &ff::frame::Video,
) -> Result<ff::frame::Video> {
    let mut surface = ff::frame::Video::empty();
    // SAFETY: The VA-API encoder owns a live frame context. Both frames remain
    // valid during transfer and the returned frame owns its surface reference.
    unsafe {
        check(raw::av_hwframe_get_buffer(
            (*encoder.as_ptr()).hw_frames_ctx,
            surface.as_mut_ptr(),
            0,
        ))
        .context("Allocate VA-API surface")?;
        check(raw::av_hwframe_transfer_data(
            surface.as_mut_ptr(),
            frame.as_ptr(),
            0,
        ))
        .context("Upload video frame to GPU")?;
    }
    surface.set_pts(frame.pts());
    Ok(surface)
}

fn check(code: i32) -> Result<(), ff::Error> {
    if code < 0 {
        Err(ff::Error::from(code))
    } else {
        Ok(())
    }
}
