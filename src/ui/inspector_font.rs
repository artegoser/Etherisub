use std::{io::Read, sync::OnceLock};

use anyhow::{Context as _, Result, ensure};
use gpui::{prelude::*, *};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::list::{ListDelegate, ListEvent, ListItem, ListState};
use gpui_component::popover::Popover;
use gpui_component::{IndexPath, Sizable};

use crate::model::inline::Emphasis;
use crate::model::{Project, formatting::FontResource};

use super::selector::{SelectorTrigger, picker_list};
use super::settings::Settings;
use super::unsaved::{modal_backdrop, modal_panel};
use super::{Editor, palette};

pub(super) struct FontPicker {
    list: Entity<ListState<Fonts>>,
    focus: FocusHandle,
    open: bool,
    request: u64,
    confirmation: Option<FontConfirmation>,
    _subscription: Subscription,
}

type ApplyFont = Box<dyn FnOnce(&mut Editor, &str, &mut Context<Editor>)>;

struct FontConfirmation {
    focus: FocusHandle,
    font: FontResource,
    faces: Vec<String>,
    cue: Option<u64>,
    project: Project,
    family: SharedString,
    apply: ApplyFont,
}

impl FontPicker {
    pub(super) fn confirming(&self) -> bool {
        self.confirmation.is_some()
    }

    pub(super) fn new(window: &mut Window, cx: &mut Context<Editor>) -> Self {
        let list = cx.new(|cx| {
            ListState::new(
                Fonts {
                    families: vec!["".into()],
                    rows: Vec::new(),
                    matching: Vec::new(),
                    query: String::new(),
                },
                window,
                cx,
            )
            .searchable(true)
        });
        let text = cx.text_system().clone();
        let task = cx.background_spawn(async move {
            std::iter::once(String::new())
                .chain(
                    text.all_font_names()
                        .into_iter()
                        .filter(|font| !font.is_empty() && !font.starts_with('.')),
                )
                .map(SharedString::from)
                .collect()
        });
        cx.spawn_in(window, async move |editor, cx| {
            let families = task.await;
            let _ = editor.update_in(cx, |editor, window, cx| {
                editor.inspector.font.list.update(cx, |list, _| {
                    list.delegate_mut().families = families;
                });
                if editor.inspector.font.open {
                    editor.set_font_picker_open(true, window, cx);
                }
            });
        })
        .detach();
        let focus = cx.focus_handle().tab_stop(true);
        let subscription = cx.subscribe_in(&list, window, |editor, list, event, window, cx| {
            if let ListEvent::Confirm(index) = event
                && let Some(family) = list.read(cx).delegate().matching.get(index.row).cloned()
            {
                let managed = editor.managed_style_name().map(str::to_owned);
                editor.choose_font(family, window, cx, move |editor, family, cx| {
                    if let Some(name) = managed {
                        editor.edit_shared_style(&name, |style| style.font = family.to_owned(), cx);
                    } else {
                        editor.set_inspector_font(family, cx);
                    }
                });
            }
            if matches!(event, ListEvent::Confirm(_) | ListEvent::Cancel) {
                editor.inspector.font.open = false;
                editor.inspector.font.focus.focus(window);
                cx.notify();
            }
        });
        Self {
            list,
            focus,
            open: false,
            request: 0,
            confirmation: None,
            _subscription: subscription,
        }
    }

    pub(super) fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
            || self.open && self.list.focus_handle(cx).contains_focused(window, cx)
    }

    pub(super) fn view(&self, family: &str, height: Pixels, cx: &mut Context<Editor>) -> Popover {
        let p = palette(cx);
        let list = self.list.clone();
        let editor = cx.entity().downgrade();
        let trigger = SelectorTrigger::new(
            Button::new("font-family")
                .small()
                .w_full()
                .h(height)
                .outline()
                .track_focus(&self.focus)
                .on_click(cx.listener(|editor, event, window, cx| {
                    if matches!(event, ClickEvent::Keyboard(_)) {
                        editor.set_font_picker_open(true, window, cx);
                    }
                })),
            font_title(family).to_owned(),
            p,
        );
        Popover::new("choose-font")
            .anchor(Corner::TopRight)
            .trigger(trigger)
            .track_focus(&self.list.focus_handle(cx))
            .open(self.open)
            .on_open_change(cx.listener(|editor, open, window, cx| {
                if editor.cue_popup.is_none() {
                    editor.set_font_picker_open(*open, window, cx);
                }
            }))
            .p(px(4.0))
            .content(move |_, _, cx| {
                div()
                    .w(px(380.0))
                    .child(picker_list(&list, "Find a font", editor.clone(), cx))
            })
    }
}

impl Editor {
    pub(super) fn set_font_picker_open(
        &mut self,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.inspector.font.open = open;
        if open {
            let selected = self
                .managed_style_name()
                .and_then(|name| self.document.project.styles.get(name))
                .map(|style| style.font.clone())
                .or_else(|| self.cue().map(|cue| self.font_family(cue).to_owned()))
                .unwrap_or_default();
            let workflow = cx.global::<Settings>().embedded_fonts_workflow();
            self.inspector.font.list.update(cx, |list, cx| {
                let fonts = list.delegate_mut();
                let attachments = self
                    .playback
                    .info
                    .as_ref()
                    .map_or(&[][..], |info| info.fonts.as_slice());
                fonts.rows = font_rows(
                    &self.document.project,
                    attachments,
                    &fonts.families,
                    workflow,
                );
                if !fonts.rows.iter().any(|row| row.family.as_ref() == selected) {
                    let unavailable = FontRow::unavailable(selected.clone().into());
                    let index = if workflow {
                        fonts
                            .rows
                            .iter()
                            .position(|row| row.system)
                            .unwrap_or(fonts.rows.len())
                    } else {
                        1.min(fonts.rows.len())
                    };
                    fonts.rows.insert(index, unavailable);
                }
                fonts.filter();
                let selected = fonts
                    .matching
                    .iter()
                    .position(|row| row.family.as_ref() == selected)
                    .or_else(|| (!fonts.matching.is_empty()).then_some(0));
                list.set_selected_index(selected.map(IndexPath::new), window, cx);
                if workflow {
                    list.scroll_to_item(IndexPath::new(0), ScrollStrategy::Top, window, cx);
                } else {
                    list.scroll_to_selected_item(window, cx);
                }
                list.focus(window, cx);
            });
        }
        cx.notify();
    }

    fn choose_font(
        &mut self,
        row: FontRow,
        window: &mut Window,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Self, &str, &mut Context<Self>) + 'static,
    ) {
        let picker = &mut self.inspector.font;
        picker.request = picker.request.wrapping_add(1);
        let request = picker.request;
        if !row.system
            || row.family.is_empty()
            || !cx.global::<Settings>().embedded_fonts_workflow()
        {
            apply(self, &row.family, cx);
            return;
        }
        let (weight, italic) = if let Some(style) = self
            .managed_style_name()
            .and_then(|n| self.document.project.styles.get(n))
        {
            (if style.emphasis[0] { 700 } else { 400 }, style.emphasis[1])
        } else {
            let Some(cue) = self.cue() else {
                return;
            };
            let at = self.inspector.selected_text(cue).map_or(0, |r| r.start);
            let run = self.text_run(cue, at);
            (run.font_weight(), Emphasis::Italic.active(run))
        };
        let id = self.selected;
        let original = self.document.project.clone();
        let family = row.family;
        let lookup = family.clone();
        self.status("Reading system font…", cx);
        let load = cx.background_spawn(async move {
            let font = system_font(&lookup, weight, italic)?;
            let faces = font.face_labels(None);
            Ok::<_, anyhow::Error>((font, faces))
        });
        cx.spawn_in(window, async move |target, cx| {
            let result = load.await;
            let _ = target.update_in(cx, |editor, window, cx| {
                if editor.inspector.font.request != request {
                    return;
                }
                editor.status(String::new(), cx);
                if editor.selected != id || *editor.document.project != original {
                    return;
                }
                let (font, faces) = match result {
                    Ok(result) => result,
                    Err(error) => {
                        editor.report(format!("Couldn’t read {family}. {error:#}"), cx);
                        return;
                    }
                };
                if original
                    .rendering
                    .fonts
                    .iter()
                    .any(|existing| existing.bytes == font.bytes)
                {
                    apply(editor, &family, cx);
                    return;
                }
                let focus = cx.focus_handle();
                focus.focus(window);
                editor.inspector.font.confirmation = Some(FontConfirmation {
                    focus,
                    font,
                    faces,
                    cue: id,
                    project: original,
                    family,
                    apply: Box::new(apply),
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn finish_font_confirmation(
        &mut self,
        confirmed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self.inspector.font.confirmation.take() else {
            return;
        };
        self.inspector.font.focus.focus(window);
        if confirmed && self.selected == pending.cue && *self.document.project == pending.project {
            let embedded = self.document.project.embed_font(pending.font);
            (pending.apply)(self, &pending.family, cx);
            if embedded {
                self.note_change(cx);
            }
        }
        cx.notify();
    }

    pub(super) fn font_confirmation(
        &self,
        corners: Corners<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let pending = self.inspector.font.confirmation.as_ref()?;
        let p = palette(cx);
        Some(
            modal_backdrop(corners).child(
                modal_panel(450.0, cx)
                    .id("embed-font-confirmation")
                    .track_focus(&pending.focus)
                    .tab_group()
                    .gap(px(12.0))
                    .child(
                        div()
                            .text_size(px(16.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Embed this system font?"),
                    )
                    .child(div().text_color(rgb(p.muted)).child(format!(
                        "{} · {:.2} MB",
                        pending.font.name,
                        pending.font.bytes.len() as f64 / 1_000_000.0
                    )))
                    .child(
                        div()
                            .id("font-variations")
                            .max_h(px(240.0))
                            .overflow_y_scroll()
                            .children(
                                pending
                                    .faces
                                    .iter()
                                    .map(|face| div().py(px(4.0)).child(face.clone())),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                Button::new("cancel-embed-font")
                                    .small()
                                    .outline()
                                    .label("Cancel")
                                    .on_click(cx.listener(|editor, _, window, cx| {
                                        editor.finish_font_confirmation(false, window, cx)
                                    })),
                            )
                            .child(
                                Button::new("confirm-embed-font")
                                    .small()
                                    .primary()
                                    .label("Embed and use")
                                    .on_click(cx.listener(|editor, _, window, cx| {
                                        editor.finish_font_confirmation(true, window, cx)
                                    })),
                            ),
                    ),
            ),
        )
    }
}

struct Fonts {
    families: Vec<SharedString>,
    rows: Vec<FontRow>,
    matching: Vec<FontRow>,
    query: String,
}

impl Fonts {
    fn filter(&mut self) {
        self.matching = self
            .rows
            .iter()
            .filter(|row| row.label.to_lowercase().contains(&self.query))
            .cloned()
            .collect();
    }
}

impl ListDelegate for Fonts {
    type Item = ListItem;

    fn items_count(&self, _: usize, _: &App) -> usize {
        self.matching.len()
    }

    fn render_item(
        &mut self,
        index: IndexPath,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) -> Option<ListItem> {
        let row = self.matching.get(index.row)?;
        Some(ListItem::new(index.row).child(div().truncate().child(row.label.clone())))
    }

    fn set_selected_index(
        &mut self,
        _: Option<IndexPath>,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) {
    }

    fn perform_search(
        &mut self,
        query: &str,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Task<()> {
        self.query = query.to_lowercase();
        self.filter();
        cx.notify();
        Task::ready(())
    }
}

#[derive(Clone, PartialEq, Eq)]
struct FontRow {
    pub family: SharedString,
    label: SharedString,
    system: bool,
}

impl FontRow {
    fn system(family: SharedString) -> Self {
        let label = font_title(&family).to_owned().into();
        Self {
            family,
            label,
            system: true,
        }
    }

    pub fn unavailable(family: SharedString) -> Self {
        Self {
            system: false,
            ..Self::system(family)
        }
    }
}

fn font_rows(
    project: &Project,
    attachments: &[FontResource],
    families: &[SharedString],
    workflow: bool,
) -> Vec<FontRow> {
    let mut embedded = embedded_rows(&project.rendering.fonts, workflow);
    for mut row in embedded_rows(attachments, workflow) {
        row.label = format!("{} · Video", row.label).into();
        embedded.push(row);
    }
    if workflow {
        embedded
            .into_iter()
            .chain(families.iter().cloned().map(FontRow::system))
            .collect()
    } else {
        let mut seen = std::collections::BTreeSet::new();
        families
            .iter()
            .cloned()
            .map(FontRow::system)
            .chain(embedded)
            .filter(|row| seen.insert(row.family.clone()))
            .collect()
    }
}

fn embedded_rows(resources: &[FontResource], workflow: bool) -> Vec<FontRow> {
    let mut fonts = resources.iter().collect::<Vec<_>>();
    fonts.sort_by_cached_key(|font| font.name.to_lowercase());
    fonts
        .into_iter()
        .flat_map(|font| {
            font.families.iter().map(move |family| {
                let label = if workflow {
                    let styles = font.face_labels(Some(family)).join(", ");
                    format!("{} · {styles}", font.name)
                } else {
                    family.clone()
                };
                FontRow {
                    family: family.clone().into(),
                    label: label.into(),
                    system: false,
                }
            })
        })
        .collect()
}

const MAX_FONT_BYTES: u64 = 64 * 1024 * 1024;

pub(super) fn read_font(path: &std::path::Path) -> Result<FontResource> {
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path)?;
    ensure!(
        file.metadata()?.len() <= MAX_FONT_BYTES,
        "Font file exceeds 64 MiB"
    );
    file.take(MAX_FONT_BYTES + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_FONT_BYTES,
        "Font file exceeds 64 MiB"
    );
    let name = path
        .file_name()
        .context("Font file has no name")?
        .to_string_lossy()
        .into_owned();
    let font = FontResource::new(name, bytes);
    ensure!(
        !font.families.is_empty(),
        "The file has no readable font family"
    );
    Ok(font)
}

fn system_font(family: &str, weight: u16, italic: bool) -> Result<FontResource> {
    static DATABASE: OnceLock<fontdb::Database> = OnceLock::new();
    let fonts = DATABASE.get_or_init(|| {
        let mut fonts = fontdb::Database::new();
        fonts.load_system_fonts();
        fonts
    });
    let id = fonts
        .query(&fontdb::Query {
            families: &[fontdb::Family::Name(family)],
            weight: fontdb::Weight(weight),
            style: if italic {
                fontdb::Style::Italic
            } else {
                fontdb::Style::Normal
            },
            ..Default::default()
        })
        .context("No installed file matches this family")?;
    match fonts
        .face_source(id)
        .context("Font source is unavailable")?
        .0
    {
        fontdb::Source::File(path) | fontdb::Source::SharedFile(path, _) => read_font(&path),
        fontdb::Source::Binary(_) => anyhow::bail!("This font is not available as a file"),
    }
}

fn font_title(family: &str) -> &str {
    if family.is_empty() {
        "System sans"
    } else {
        family
    }
}
