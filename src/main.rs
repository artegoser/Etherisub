mod debug_log;
mod formats;
mod libass;
mod mcp;
mod media;
mod model;
mod subtitle_tracks;
mod ui;
mod video_export;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(version, about = "Subtitle and motion editor")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Serve the active editor to an MCP client over standard input and output
    Mcp,
    /// Open a project, subtitle file or media file in the editor
    Open { path: Option<PathBuf> },
    /// Convert between Etherisub projects, ETHS, SRT, WebVTT, ASS, SSA, LRC and TTML
    Convert {
        input: PathBuf,
        output: PathBuf,
        /// Sample complex ASS/SSA animation at this rate (up to 100 fps)
        #[arg(long)]
        fps: Option<f64>,
    },
    /// List editable subtitle streams in a media container
    Tracks { input: PathBuf },
    /// Extract an embedded subtitle stream by index
    ExtractTrack {
        input: PathBuf,
        index: usize,
        output: PathBuf,
    },
    /// Replace a subtitle stream in the original media file
    ReplaceTrack {
        input: PathBuf,
        index: usize,
        subtitles: PathBuf,
        #[arg(long, value_enum)]
        format: Option<subtitle_tracks::SubtitleFormat>,
    },
    /// Add a new subtitle track to an MKV, MP4, MOV, or WebM file
    AppendTrack {
        input: PathBuf,
        subtitles: PathBuf,
        #[arg(long, value_enum)]
        format: Option<subtitle_tracks::SubtitleFormat>,
        #[arg(long)]
        title: Option<String>,
    },
    /// Copy media into a container with an additional subtitle track
    MuxSubtitles {
        input: PathBuf,
        subtitles: PathBuf,
        output: PathBuf,
        #[arg(long, value_enum)]
        format: Option<subtitle_tracks::SubtitleFormat>,
        #[arg(long)]
        title: Option<String>,
    },
    /// Render subtitles into a new video
    Render {
        input: PathBuf,
        output: PathBuf,
        #[arg(long)]
        height: Option<u32>,
        #[arg(long, default_value_t = 4)]
        quality: u8,
        #[arg(long)]
        no_audio: bool,
        /// Use the software encoder even when hardware acceleration is available
        #[arg(long)]
        cpu: bool,
    },
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Some(Command::Mcp) => mcp::serve(),
        Some(Command::Convert { input, output, fps }) => {
            if fps.is_none()
                && formats::Format::from_path(&input)? == formats::Format::Ass
                && formats::Format::from_path(&output)? == formats::Format::Ass
            {
                return formats::copy_ass(&input, &output);
            }
            let (project, warnings) = formats::read(&input)?;
            let video_size = project.media.as_ref().and_then(|media| {
                let path = input
                    .parent()
                    .unwrap_or_else(|| std::path::Path::new("."))
                    .join(media);
                media::probe_video_size(&path).ok().flatten()
            });
            let mut project = if let Some(size) = video_size {
                formats::for_video_canvas(&project, size)
            } else {
                std::borrow::Cow::Borrowed(&project)
            };
            if let Some(fps) = fps {
                anyhow::ensure!(
                    matches!(
                        formats::Format::from_path(&output)?,
                        formats::Format::Ass | formats::Format::Ssa
                    ) && (0.01..=100.).contains(&fps),
                    "--fps requires an ASS or SSA output and a rate between 0.01 and 100"
                );
                project.to_mut().fps = fps;
                project.to_mut().frames = Default::default();
            }
            for warning in warnings
                .into_iter()
                .chain(formats::write(&project, &output)?)
            {
                eprintln!("{warning}");
            }
            Ok(())
        }
        Some(Command::Tracks { input }) => {
            for track in subtitle_tracks::tracks(&input)? {
                println!("{}", track.label());
            }
            Ok(())
        }
        Some(Command::ExtractTrack {
            input,
            index,
            output,
        }) => {
            for warning in subtitle_tracks::convert_extract(&input, index, &output)? {
                eprintln!("{warning}");
            }
            Ok(())
        }
        Some(Command::ReplaceTrack {
            input,
            index,
            subtitles,
            format,
        }) => {
            let (project, mut warnings) = formats::read(&subtitles)?;
            warnings.extend(subtitle_tracks::replace(&input, index, &project, format)?);
            for warning in warnings {
                eprintln!("{warning}");
            }
            Ok(())
        }
        Some(Command::AppendTrack {
            input,
            subtitles,
            format,
            title,
        }) => {
            let (project, mut warnings) = formats::read(&subtitles)?;
            warnings.extend(subtitle_tracks::append(
                &input,
                &project,
                format,
                &subtitle_tracks::TrackMetadata {
                    title: title.unwrap_or_default(),
                    ..Default::default()
                },
            )?);
            for warning in warnings {
                eprintln!("{warning}");
            }
            Ok(())
        }
        Some(Command::MuxSubtitles {
            input,
            subtitles,
            output,
            format,
            title,
        }) => {
            let (project, mut warnings) = formats::read(&subtitles)?;
            warnings.extend(subtitle_tracks::export(
                &input,
                &output,
                &project,
                format,
                &subtitle_tracks::TrackMetadata {
                    title: title.unwrap_or_default(),
                    ..Default::default()
                },
            )?);
            for warning in warnings {
                eprintln!("{warning}");
            }
            Ok(())
        }
        Some(Command::Render {
            input,
            output,
            height,
            quality,
            no_audio,
            cpu,
        }) => {
            let (project, _) = formats::read(&input)?;
            let source = project
                .media
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("The project has no media source"))?;
            let source = input
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."))
                .join(source);
            video_export::render(
                &project,
                &source,
                &output,
                video_export::Settings {
                    height,
                    quality,
                    audio: !no_audio,
                    use_gpu: !cpu,
                    ..Default::default()
                },
                None,
                |update| {
                    if let video_export::Update::Encoder(backend) = update {
                        eprintln!("Rendering with {}", backend.label());
                    }
                },
            )
        }
        Some(Command::Open { path }) => {
            ui::run(path);
            Ok(())
        }
        None => {
            ui::run(None);
            Ok(())
        }
    }
}
