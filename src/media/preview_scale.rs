use std::ffi::CStr;
use std::ptr;

use anyhow::{Context, Result, ensure};
use ffmpeg_next::{self as ff, ffi as raw, filter, format::Pixel, frame};

pub(super) struct Scaler {
    _graph: filter::Graph,
    input: filter::Context,
    output: filter::Context,
    pool_id: *const u8,
    size: (u32, u32),
    color: (ff::color::Space, ff::color::Range),
}

impl Scaler {
    pub(super) fn supported(source: &frame::Video) -> bool {
        if source.format() != Pixel::VAAPI || filter::find("scale_vaapi").is_none() {
            return false;
        }
        // SAFETY: The decoded frame owns its hardware frame pool reference.
        unsafe {
            let pool = (*source.as_ptr()).hw_frames_ctx.as_ref();
            pool.is_some_and(|pool| {
                let context = &*pool.data.cast::<raw::AVHWFramesContext>();
                context.sw_format == raw::AVPixelFormat::AV_PIX_FMT_NV12
            })
        }
    }

    pub(super) fn new(source: &frame::Video, size: (u32, u32)) -> Result<Self> {
        let mut graph = filter::Graph::new();
        // SAFETY: The decoded frame retains the pool reference for this call.
        // The graph takes its own reference when the input is configured.
        let (mut input, pool_id) = unsafe {
            (*graph.as_mut_ptr()).nb_threads = 1;
            let pool = (*source.as_ptr()).hw_frames_ctx;
            ensure!(!pool.is_null(), "Missing VA-API frame pool");
            (
                buffer(&mut graph, c"video", pool, source)?,
                (*pool).data.cast_const(),
            )
        };
        let (width, height) = size;
        let mut scaler = graph.add(
            &filter::find("scale_vaapi").context("Find the VA-API preview scaler")?,
            "scale",
            &format!("w={width}:h={height}:format=bgra:out_range=full"),
        )?;
        let mut output = graph.add(
            &filter::find("buffersink").context("Find the video filter output")?,
            "output",
            "",
        )?;
        // SAFETY: These contexts all belong to the same live graph.
        unsafe {
            check(raw::avfilter_link(
                input.as_mut_ptr(),
                0,
                scaler.as_mut_ptr(),
                0,
            ))?;
            check(raw::avfilter_link(
                scaler.as_mut_ptr(),
                0,
                output.as_mut_ptr(),
                0,
            ))?;
        }
        graph
            .validate()
            .context("Configure the VA-API preview scaler")?;
        Ok(Self {
            _graph: graph,
            input,
            output,
            pool_id,
            size,
            color: (source.color_space(), source.color_range()),
        })
    }

    pub(super) fn accepts(&self, source: &frame::Video, size: (u32, u32)) -> bool {
        // SAFETY: The frame keeps its pool live throughout this call.
        let pool = unsafe { (*source.as_ptr()).hw_frames_ctx.as_ref() };
        pool.is_some_and(|pool| self.pool_id == pool.data.cast_const())
            && self.size == size
            && self.color == (source.color_space(), source.color_range())
    }

    pub(super) fn convert(&mut self, source: &frame::Video) -> Result<frame::Video> {
        self.input.source().add(source)?;
        let mut surface = frame::Video::empty();
        self.output.sink().frame(&mut surface)?;
        let picture = download(&surface)?;
        ensure!(
            picture.format() == Pixel::BGRA,
            "Expected a BGRA preview frame"
        );
        Ok(picture)
    }
}

pub(super) fn download(frame: &frame::Video) -> Result<frame::Video> {
    let mut downloaded = frame::Video::empty();
    // SAFETY: Both frame references are owned for the duration of this conversion.
    unsafe {
        check(raw::av_hwframe_transfer_data(
            downloaded.as_mut_ptr(),
            frame.as_ptr(),
            0,
        ))
        .context("Read back a preview frame")?;
    }
    Ok(downloaded)
}

// SAFETY: The graph and pool references remain live throughout this call.
unsafe fn buffer(
    graph: &mut filter::Graph,
    name: &CStr,
    pool: *mut raw::AVBufferRef,
    source: &frame::Video,
) -> Result<filter::Context> {
    let filter = filter::find("buffer").context("Find the video filter input")?;
    // SAFETY: The graph owns the new filter. Parameters take a borrowed pool
    // pointer and the buffer source acquires its own reference when configured.
    unsafe {
        let ctx =
            raw::avfilter_graph_alloc_filter(graph.as_mut_ptr(), filter.as_ptr(), name.as_ptr());
        ensure!(!ctx.is_null(), "Allocate a video filter input");
        let parameters = raw::av_buffersrc_parameters_alloc();
        ensure!(!parameters.is_null(), "Allocate video filter parameters");
        (*parameters).format = raw::AVPixelFormat::from(Pixel::VAAPI) as i32;
        (*parameters).width = source.width() as i32;
        (*parameters).height = source.height() as i32;
        (*parameters).time_base = ff::Rational(1, 1_000).into();
        (*parameters).sample_aspect_ratio = source.aspect_ratio().into();
        (*parameters).hw_frames_ctx = pool;
        let result = raw::av_buffersrc_parameters_set(ctx, parameters);
        raw::av_free(parameters.cast());
        check(result)?;
        // These options are absent on older FFmpeg builds. Frame metadata
        // still reaches the scaler in the decoded AVFrame.
        for (option, value) in [
            (
                c"colorspace",
                raw::AVColorSpace::from(source.color_space()) as i64,
            ),
            (
                c"range",
                raw::AVColorRange::from(source.color_range()) as i64,
            ),
        ] {
            let result = raw::av_opt_set_int(
                ctx.cast(),
                option.as_ptr(),
                value,
                raw::AV_OPT_SEARCH_CHILDREN,
            );
            if result != raw::AVERROR_OPTION_NOT_FOUND {
                check(result)?;
            }
        }
        check(raw::avfilter_init_str(ctx, ptr::null()))?;
        Ok(filter::Context::wrap(ctx))
    }
}

fn check(code: i32) -> Result<(), ff::Error> {
    if code < 0 {
        Err(ff::Error::from(code))
    } else {
        Ok(())
    }
}
