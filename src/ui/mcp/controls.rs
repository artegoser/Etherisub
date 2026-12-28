use super::*;
use crate::ui::{inspector::InspectorTab, vector_preview::Tool};
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Controls {
    tab: Option<String>,
    panel: Option<String>,
    preview: Option<String>,
    action: Option<String>,
    speed: Option<f64>,
    start: Option<f64>,
    end: Option<f64>,
    #[serde(rename = "loop")]
    repeat: bool,
    frames: Option<i32>,
    zoom: Option<f64>,
    anchor: Option<f64>,
    fit: bool,
    id: Option<u64>,
    revision: Option<String>,
    time: Option<f64>,
    destination: Option<f64>,
}

impl Editor {
    pub(super) fn mcp_dialogs(&self) -> Vec<&'static str> {
        let mut dialogs = Vec::new();
        for (active, name) in [
            (self.unsaved.is_some(), "unsaved"),
            (self.recovery.open, "recovery"),
            (self.file_picker.is_some(), "file_picker"),
            (self.export_review.is_some(), "export_review"),
            (self.render_settings_open, "render_settings"),
            (self.mux_settings_open, "mux_settings"),
            (self.track_settings.is_some(), "track_settings"),
            (self.video_render.is_some(), "video_render"),
            (self.track_sync.is_some(), "track_sync"),
            (self.ass_source.is_some(), "ass_source"),
            (self.style_popup_open(), "styles"),
            (self.inspector.font.confirming(), "font"),
            (self.media_job.is_some(), "media_job"),
        ] {
            if active {
                dialogs.push(name);
            }
        }
        dialogs
    }

    fn ui_state(&self) -> Value {
        let waveform = &self.playback.waveform;
        let bin = self.playback.time * waveform.bins_per_second;
        let peak = (!waveform.peaks.is_empty()).then(|| waveform.peaks.peak(bin, bin + 1.));
        let preview = match self.preview_tool {
            Tool::Select => "select",
            Tool::Text => "text",
            Tool::Pan => "pan",
            Tool::Split => "split",
            Tool::Draw(_) => "draw",
            Tool::Mask(_) => "mask",
            Tool::EditPath => "edit_path",
            Tool::EditMask => "edit_mask",
        };
        let panel = match self.inspector.tab {
            InspectorTab::Caption => "caption",
            InspectorTab::Style => "style",
            InspectorTab::Layout => "layout",
        };
        json!({"revision":self.revision(),"tab":if self.tab==Tab::Timeline{"timeline"}else{"cues"},"panel":panel,"preview":preview,
            "dialogs":self.mcp_dialogs(),"waveform":{"complete":waveform.complete,"peak":peak},"selected":self.selected_cue_ids(),"playhead":self.playback.time,"playing":self.playback.clock.is_some(),
            "speed":self.playback.speed.unwrap_or(1.),"range":self.playback.range,"loading":self.playback.loading,
            "cue_list_scroll":-f32::from(self.cue_list_scroll.0.borrow().base_handle.offset().y),
            "timeline":{"start":self.view.start,"end":self.view.end(),"span":self.view.span},"markers":self.document.project.markers})
    }

    fn pause_transport(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.playback.clock.is_some() {
            self.toggle_play(window, cx);
        }
        self.playback.range = None;
    }

    pub(super) fn controls(
        &mut self,
        name: &str,
        args: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Reply> {
        let c: Controls = serde_json::from_value(args)?;
        if name != "get_ui_state" {
            self.require_idle(window, cx)?;
        }
        match name {
            "get_ui_state" => {}
            "set_ui_state" => {
                let tab = match c.tab.as_deref() {
                    None => None,
                    Some("timeline") => Some(Tab::Timeline),
                    Some("cues") => Some(Tab::Cues),
                    _ => anyhow::bail!("Invalid tab"),
                };
                let panel = match c.panel.as_deref() {
                    None => None,
                    Some("caption") => Some(InspectorTab::Caption),
                    Some("layout") => Some(InspectorTab::Layout),
                    Some("style") => Some(InspectorTab::Style),
                    _ => anyhow::bail!("Invalid panel"),
                };
                let preview = match c.preview.as_deref() {
                    None => None,
                    Some("select") => Some(Tool::Select),
                    Some("text") => Some(Tool::Text),
                    Some("pan") => Some(Tool::Pan),
                    Some("split") => Some(Tool::Split),
                    _ => anyhow::bail!("Invalid preview mode"),
                };
                if let Some(t) = tab {
                    self.show_tab(t, window, cx);
                }
                if let Some(t) = panel {
                    self.select_inspector_tab(t, window, cx);
                }
                if let Some(t) = preview {
                    self.choose_preview_tool(t, window, cx);
                }
            }
            "playback" => {
                ensure!(
                    matches!(c.action.as_deref(), Some("play" | "pause" | "stop"))
                        || c.action.is_none() && c.speed.is_some(),
                    "Invalid playback command"
                );
                if let Some(speed) = c.speed {
                    ensure!((0.25..=4.).contains(&speed), "Speed must be 0.25 to 4");
                    self.playback.speed = Some(speed);
                    if let Some(media) = &self.playback.media {
                        media.set_speed(speed);
                    }
                    self.set_time(self.playback.time, crate::media::Seek::Position, window, cx);
                }
                match c.action.as_deref() {
                    Some("play") => {
                        self.playback.range = None;
                        if self.playback.clock.is_none() {
                            self.toggle_play(window, cx);
                        }
                    }
                    Some(action) => {
                        self.pause_transport(window, cx);
                        if action == "stop" {
                            self.seek(0., window, cx);
                        }
                    }
                    None => {}
                }
            }
            "play_range" => {
                let (start, end) = (
                    c.start.context("Missing start")?,
                    c.end.context("Missing end")?,
                );
                ensure!(
                    start >= 0. && end > start && end <= self.duration(),
                    "Invalid playback interval"
                );
                self.pause_transport(window, cx);
                self.playback.loop_cue = false;
                self.set_time(start, crate::media::Seek::Position, window, cx);
                self.playback.range = Some((start, end, c.repeat));
                self.toggle_play(window, cx);
            }
            "step_frame" => {
                let delta = c.frames.unwrap_or(1);
                ensure!(
                    (-10000..=10000).contains(&delta) && delta != 0,
                    "Invalid frame count"
                );
                self.pause_transport(window, cx);
                let p = &self.document.project;
                let frame = p
                    .frame(self.playback.time)
                    .saturating_add_signed(i64::from(delta));
                self.seek(p.frame_time(frame).min(self.duration()), window, cx);
                self.reveal_time();
            }
            "timeline_view" => {
                let mut view = self.view;
                if c.fit {
                    view.fit(self.duration());
                }
                if let Some(start) = c.start {
                    ensure!(start >= 0. && start <= 172800., "Invalid start");
                    view.start = start;
                }
                if let Some(end) = c.end {
                    ensure!(
                        c.start.is_some() && (0.25..=172800.).contains(&(end - view.start)),
                        "Supply start and end at least 0.25s apart"
                    );
                    view.span = end - view.start;
                }
                if let Some(zoom) = c.zoom {
                    ensure!(zoom > 0., "Invalid zoom");
                    view.zoom(1. / zoom, c.anchor.unwrap_or(self.playback.time));
                }
                self.view_transition = None;
                self.playback.detached_view = true;
                self.view = view;
                cx.notify();
            }
            "focus_subtitle" => {
                self.check_revision(c.revision.as_deref().context("Missing revision")?)?;
                let id = c.id.context("Missing id")?;
                ensure!(
                    self.document.project.index(id).is_some(),
                    "Unknown subtitle"
                );
                self.pause_transport(window, cx);
                self.clear_cue_selection(cx);
                self.view_transition = None;
                self.select(id, true, window, cx);
            }
            "edit_markers" => {
                self.check_revision(c.revision.as_deref().context("Missing revision")?)?;
                let time = c.time.context("Missing time")?;
                let action = c.action.as_deref().context("Missing action")?;
                ensure!(
                    time >= 0. && matches!(action, "add" | "move" | "remove"),
                    "Invalid marker action"
                );
                let mut markers = self.document.project.markers.clone();
                if action != "add" {
                    let i = markers
                        .iter()
                        .position(|v| (*v - time).abs() <= 1e-6)
                        .context("No marker at that time")?;
                    markers.remove(i);
                }
                if action != "remove" {
                    let at = if action == "move" {
                        c.destination.context("Missing destination")?
                    } else {
                        time
                    };
                    ensure!(
                        at >= 0. && markers.iter().all(|v| (*v - at).abs() > 1e-6),
                        "Invalid or duplicate marker"
                    );
                    markers.insert(markers.partition_point(|v| *v < at), at);
                }
                self.finish_history();
                self.document.project.markers = markers;
                self.note_change_preserving_keys(cx);
            }
            _ => anyhow::bail!("Unknown control"),
        }
        Ok(Reply::Text(self.ui_state()))
    }
}
