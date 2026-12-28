use super::*;
use crate::subtitle_tracks::sync::Source;
use gpui::AppContext;
use track_sync::{Alignment, Method};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    revision: String,
    method: Option<String>,
    ids: Option<BTreeSet<u64>>,
    #[serde(default)]
    apply: bool,
    #[serde(default)]
    refine: bool,
}

pub(super) struct Estimate {
    options: Options,
    audio: usize,
    alignment: Alignment,
}

impl Editor {
    pub(super) fn estimate_sync(
        &self,
        args: Value,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Result<gpui::Task<Result<Estimate>>> {
        self.require_idle(window, cx)?;
        let options: Options = serde_json::from_value(args)?;
        self.check_revision(&options.revision)?;
        let method = match options.method.as_deref().unwrap_or("subaligner") {
            "classic" => Method::Classic,
            "subaligner" => Method::Subaligner,
            _ => anyhow::bail!("Unknown synchronization method"),
        };
        let project = &self.document.project;
        let path = project.media.clone().context("Open media first")?;
        let audio = self
            .playback
            .info
            .as_ref()
            .and_then(|i| i.selected_audio)
            .context("No selected audio")?;
        let selected = project
            .cues
            .iter()
            .filter(|cue| options.ids.as_ref().is_none_or(|ids| ids.contains(&cue.id)))
            .collect::<Vec<_>>();
        ensure!(
            options
                .ids
                .as_ref()
                .is_none_or(|ids| ids.len() == selected.len()),
            "Unknown cue"
        );
        let cues = selected
            .into_iter()
            .filter(|cue| !cue.is_drawing() && !cue.text.trim().is_empty())
            .map(|cue| (cue.start, cue.end))
            .collect::<Vec<_>>();
        ensure!(!cues.is_empty(), "No spoken subtitles to align");
        Ok(cx.background_spawn(async move {
            let alignment = Source::capture(&path)?.align_cues(audio, cues, method)?;
            Ok(Estimate {
                options,
                audio,
                alignment,
            })
        }))
    }

    pub(super) fn finish_sync(
        &mut self,
        estimate: Estimate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Reply> {
        let Estimate {
            options,
            audio,
            alignment,
        } = estimate;
        self.check_revision(&options.revision)?;
        ensure!(
            self.playback.info.as_ref().and_then(|i| i.selected_audio) == Some(audio),
            "Selected audio track changed"
        );
        let ms = alignment.global.milliseconds();
        let sections=alignment.sections.iter().map(|section|json!({"start":section.start,"end":section.end,"offset_ms":section.offset.milliseconds()})).collect::<Vec<_>>();
        let mut draft = (*self.document.project).clone();
        let shifted = draft.shift_by(|cue| {
            if options
                .ids
                .as_ref()
                .is_some_and(|ids| !ids.contains(&cue.id))
            {
                return 0.;
            }
            let delta = if options.refine {
                super::super::track_sync::section_delta(&alignment, cue.start)
            } else {
                0
            };
            f64::from(ms + delta) / 1000.
        })?;
        draft.validate()?;
        if options.apply && shifted > 0 {
            self.require_idle(window, cx)?;
            self.apply_agent_edit(draft, self.selected, window, cx);
        }
        Ok(Reply::Text(
            json!({"revision":self.revision(),"audio_track":audio,"offset_ms":ms,"sections":sections,"shifted":shifted,"applied":options.apply&&shifted>0}),
        ))
    }
}
