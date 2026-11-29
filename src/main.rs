mod formats;
mod media;
mod model;
mod ui;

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
