use super::*;
use crate::{formats, media, subtitle_tracks};
use gpui::AppContext;
use std::path::PathBuf;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    revision: String,
    path: Option<PathBuf>,
    media: Option<PathBuf>,
    kind: Option<String>,
    index: Option<usize>,
    width: Option<u32>,
    height: Option<u32>,
    fps: Option<f64>,
    #[serde(default)]
    discard: bool,
    #[serde(default)]
    overwrite: bool,
}

enum Action {
    New(Project, bool, bool),
    Open(PathBuf, Project),
    Import(Project),
    Load(PathBuf),
    Close,
    Save(PathBuf),
    Track(String, usize),
    Embedded(PathBuf, subtitle_tracks::Track, Project),
}
pub(super) struct Prepared {
    options: Options,
    action: Action,
    warnings: Vec<&'static str>,
}

fn local(path: Option<PathBuf>) -> Result<PathBuf> {
    let path = path.context("Missing path")?;
    ensure!(path.is_absolute(), "Use an absolute local path");
    Ok(path)
}

impl Editor {
    pub(super) fn list_tracks(&self) -> Value {
        let info = self.playback.info.as_ref();
        json!({"revision":self.revision(),"loading":self.playback.loading,
            "video":info.into_iter().flat_map(|i|i.video_tracks.iter().map(|(index,[width,height])|json!({"index":index,"width":width,"height":height,"selected":Some(*index)==i.selected_video}))).collect::<Vec<_>>(),
            "audio":info.into_iter().flat_map(|i|i.audio_tracks.iter().map(|t|json!({"index":t.index,"label":t.label(),"codec":t.codec,"selected":Some(t.index)==i.selected_audio}))).collect::<Vec<_>>(),
            "subtitle":info.into_iter().flat_map(|i|i.subtitles.iter().map(|t|json!({"index":t.index,"label":t.label(),"selected":self.document.embedded.as_ref().is_some_and(|s|s.index==t.index)}))).collect::<Vec<_>>()})
    }

    pub(super) fn prepare_project(
        &self,
        name: String,
        args: Value,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Result<gpui::Task<Result<Prepared>>> {
        self.require_idle(window, cx)?;
        let mut options: Options = serde_json::from_value(args)?;
        self.check_revision(&options.revision)?;
        let current = self.document.project.media.clone();
        let track = self
            .playback
            .info
            .as_ref()
            .and_then(|i| i.subtitles.iter().find(|t| Some(t.index) == options.index))
            .cloned();
        let remove_unused = cx
            .global::<crate::ui::settings::Settings>()
            .remove_unused_styles_on_import;
        Ok(cx.background_spawn(async move {
            let mut warnings = Vec::new();
            let action = match name.as_str() {
                "new_project" => {
                    let mut p = Project::default();
                    if let Some(path) = options.media.take() {
                        let path = local(Some(path))?;
                        ensure!(path.is_file(), "Media file unavailable");
                        let info = media::probe_media(&path)?;
                        if info.video {
                            p.width = info.width;
                            p.height = info.height;
                            p.fps = info.fps;
                        }
                        p.media = Some(path);
                    }
                    p.width = options.width.unwrap_or(p.width);
                    p.height = options.height.unwrap_or(p.height);
                    p.fps = options.fps.unwrap_or(p.fps);
                    p.validate()?;
                    Action::New(
                        p,
                        options.width.is_some() || options.height.is_some(),
                        options.fps.is_some(),
                    )
                }
                "close_project" => Action::Close,
                "load_media" => {
                    let path = local(options.path.take())?;
                    ensure!(path.is_file(), "Media file unavailable");
                    media::probe_media(&path)?;
                    Action::Load(path)
                }
                "open_project" | "import_subtitles" => {
                    let path = local(options.path.take())?;
                    ensure!(path.is_file(), "File unavailable");
                    let (p, importing, notes) = Self::read_document(&path, remove_unused)?;
                    ensure!(
                        importing == (name == "import_subtitles"),
                        "Use open_project for projects or import_subtitles for subtitle files"
                    );
                    warnings = notes;
                    if importing {
                        Action::Import(p)
                    } else {
                        Action::Open(path, p)
                    }
                }
                "save_as" => {
                    let path = local(options.path.take())?;
                    ensure!(
                        path.extension()
                            .is_some_and(|e| e.eq_ignore_ascii_case("ether")),
                        "Use an .ether destination"
                    );
                    ensure!(
                        options.overwrite || !path.try_exists()?,
                        "Destination exists. Set overwrite=true to replace it."
                    );
                    Action::Save(path)
                }
                "switch_track" => {
                    let i = options.index.context("Missing stream index")?;
                    let kind = options.kind.take().context("Missing stream kind")?;
                    if kind == "subtitle" {
                        let track = track.context("Unknown subtitle stream")?;
                        let path = current.context("Missing media")?;
                        let (p, notes) = subtitle_tracks::extract(&path, i)?;
                        let (mut p, notes) = formats::for_editing(p, notes);
                        if remove_unused {
                            p.retain_used_styles();
                        }
                        p.separate_layer_overlaps();
                        warnings = notes;
                        Action::Embedded(path, track, p)
                    } else {
                        Action::Track(kind, i)
                    }
                }
                _ => anyhow::bail!("Unknown project tool"),
            };
            Ok(Prepared {
                options,
                action,
                warnings,
            })
        }))
    }

    pub(super) fn finish_project(
        &mut self,
        prepared: Prepared,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Reply> {
        let Prepared {
            action,
            options,
            warnings,
        } = prepared;
        self.require_idle(window, cx)?;
        self.check_revision(&options.revision)?;
        self.finish_history();
        if matches!(
            action,
            Action::New(..) | Action::Close | Action::Open(..) | Action::Embedded(..)
        ) {
            ensure!(
                !self.project_dirty() || options.discard,
                "Unsaved changes. Save or explicitly set discard=true"
            );
        }
        let mut imported = Vec::new();
        match action {
            Action::New(p, canvas, fps) => {
                self.remember_playhead();
                self.discard_current_recovery(cx);
                self.install_project(p, None, false, vec![], window, cx);
                self.playback.keep_canvas = canvas;
                if fps {
                    self.playback.fit_on_open = false;
                }
            }
            Action::Close => self.new_project(window, cx),
            Action::Open(path, p) => {
                self.remember_playhead();
                self.discard_current_recovery(cx);
                let playhead = p.playhead;
                self.install_project(p, Some(path), false, warnings.clone(), window, cx);
                self.remember_project(playhead);
            }
            Action::Load(path) => {
                self.load_media(path, true, window, cx);
                self.playback.auto_open_track = false;
            }
            Action::Save(path) => {
                let (done, result) = std::sync::mpsc::channel();
                self.prepare_file(
                    path,
                    Save::ProjectAs,
                    None,
                    Some((done, options.overwrite)),
                    window,
                    cx,
                );
                return Ok(Reply::Saving(result));
            }
            Action::Import(mut incoming) => {
                let mut draft = self.document.project.clone();
                incoming.resize_canvas([draft.width, draft.height]);
                let mut names = std::collections::BTreeMap::new();
                for (name, style) in std::mem::take(&mut incoming.styles) {
                    if draft.styles.get(&name) != Some(&style) {
                        let new = draft
                            .insert_style_copy(&name, style)
                            .context("Invalid imported style")?;
                        names.insert(name, new);
                    }
                }
                incoming.remap_style_names(&names);
                draft.speakers.extend(incoming.speakers);
                let mut id = draft.cues.iter().map(|c| c.id).max().unwrap_or(0);
                for mut cue in incoming.cues {
                    id = id.checked_add(1).context("No available IDs")?;
                    cue.id = id;
                    imported.push(id);
                    while !draft.can_place_cue(id, cue.layer, cue.start, cue.end) {
                        cue.layer = cue.layer.checked_add(1).context("No available layer")?;
                    }
                    draft.cues.push(cue);
                }
                draft.validate()?;
                self.apply_agent_edit(draft, imported.first().copied(), window, cx);
            }
            Action::Embedded(source, track, p) => {
                self.install_track(p, warnings.clone(), source, track, window, cx)
            }
            Action::Track(kind, index) => {
                let info = self.playback.info.as_mut().context("Open media first")?;
                match kind.as_str() {
                    "audio" => {
                        ensure!(
                            info.audio_tracks.iter().any(|t| t.index == index),
                            "Unknown audio stream"
                        );
                        info.selected_audio = Some(index);
                    }
                    "video" => {
                        ensure!(
                            info.video_tracks.iter().any(|(i, _)| *i == index),
                            "Unknown video stream"
                        );
                        info.selected_video = Some(index);
                        self.document.update_frame_grid(Default::default());
                        self.clear_picture(window);
                    }
                    _ => anyhow::bail!("Unknown stream kind"),
                }
                self.reopen_media(window, cx);
            }
        }
        Ok(Reply::Text(
            json!({"revision":self.revision(),"path":self.document.path,"loading":self.playback.loading,"imported":imported,"warnings":warnings}),
        ))
    }
}
