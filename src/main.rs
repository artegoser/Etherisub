mod debug_log;
mod formats;
mod libass;
mod matroska;
mod media;
mod model;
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
    /// Open a project, subtitle file or media file in the editor
    Open { path: Option<PathBuf> },
    /// Convert between Etherisub, SRT, WebVTT and ASS
    Convert { input: PathBuf, output: PathBuf },
    /// List editable subtitle streams in an MKV
    Tracks { input: PathBuf },
    /// Extract an MKV subtitle stream by index
    ExtractTrack {
        input: PathBuf,
        index: usize,
        output: PathBuf,
    },
    /// Replace a subtitle stream in the original MKV
    ReplaceTrack {
        input: PathBuf,
        index: usize,
        subtitles: PathBuf,
        #[arg(long, value_enum)]
        format: Option<matroska::SubtitleFormat>,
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
    },
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Some(Command::Convert { input, output }) => {
            let (project, warnings) = formats::read(&input)?;
            for warning in warnings
                .into_iter()
                .chain(formats::write(&project, &output)?)
            {
                eprintln!("{warning}");
            }
            Ok(())
        }
        Some(Command::Tracks { input }) => {
            for track in matroska::tracks(&input)? {
                println!("{}", track.label());
            }
            Ok(())
        }
        Some(Command::ExtractTrack {
            input,
            index,
            output,
        }) => {
            for warning in matroska::convert_extract(&input, index, &output)? {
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
            warnings.extend(matroska::replace(&input, index, &project, format)?);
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
                },
                |_| {},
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
