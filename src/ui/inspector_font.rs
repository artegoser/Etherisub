use gpui::{prelude::*, *};
use gpui_component::button::Button;
use gpui_component::list::{List, ListDelegate, ListEvent, ListItem, ListState};
use gpui_component::popover::Popover;
use gpui_component::{IndexPath, Sizable};

use super::selector::SelectorTrigger;
use super::{Editor, palette};

pub(super) struct FontPicker {
    list: Entity<ListState<Fonts>>,
    focus: FocusHandle,
    open: bool,
    _subscription: Subscription,
}

impl FontPicker {
    pub(super) fn families<'a>(&'a self, cx: &'a App) -> &'a [SharedString] {
        &self.list.read(cx).delegate().families
    }

    pub(super) fn new(window: &mut Window, cx: &mut Context<Editor>) -> Self {
        let list = cx.new(|cx| {
            ListState::new(
                Fonts {
                    families: vec!["".into()],
                    embedded: Vec::new(),
                    matching: Vec::new(),
                    query: String::new(),
                    unavailable: None,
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
                editor.set_inspector_font(&family, cx);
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
                editor.set_font_picker_open(*open, window, cx);
            }))
            .p(px(4.0))
            .content(move |_, _, _| {
                div().w(px(250.0)).child(
                    List::new(&list)
                        .small()
                        .search_placeholder("Find a font")
                        .max_h(px(260.0)),
                )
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
                .cue()
                .map(|cue| self.inspector.font_family(cue).to_owned())
                .unwrap_or_default();
            let embedded = self
                .project
                .rendering
                .fonts
                .iter()
                .flat_map(|font| &font.families)
                .cloned()
                .map(SharedString::from)
                .collect();
            self.inspector.font.list.update(cx, |list, cx| {
                let fonts = list.delegate_mut();
                fonts.embedded = embedded;
                fonts.unavailable = (!fonts
                    .families
                    .iter()
                    .chain(&fonts.embedded)
                    .any(|family| family.as_ref() == selected))
                .then(|| selected.clone().into());
                fonts.filter();
                let selected = fonts
                    .matching
                    .iter()
                    .position(|family| family.as_ref() == selected)
                    .or_else(|| (!fonts.matching.is_empty()).then_some(0));
                list.set_selected_index(selected.map(IndexPath::new), window, cx);
                list.scroll_to_selected_item(window, cx);
                list.focus(window, cx);
            });
        }
        cx.notify();
    }
}

struct Fonts {
    families: Vec<SharedString>,
    embedded: Vec<SharedString>,
    matching: Vec<SharedString>,
    query: String,
    unavailable: Option<SharedString>,
}

impl Fonts {
    fn filter(&mut self) {
        let matches = |family: &str| font_title(family).to_lowercase().contains(&self.query);
        self.matching = self
            .families
            .iter()
            .filter(|family| matches(family))
            .cloned()
            .collect();
        for family in self.embedded.iter().filter(|family| matches(family)) {
            if !self.matching.contains(family) {
                self.matching.push(family.clone());
            }
        }
        if let Some(family) = self.unavailable.as_ref().filter(|family| matches(family)) {
            self.matching
                .insert(1.min(self.matching.len()), family.clone());
        }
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
        let family = self.matching.get(index.row)?;
        Some(ListItem::new(index.row).child(font_title(family).to_owned()))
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

fn font_title(family: &str) -> &str {
    if family.is_empty() {
        "System sans"
    } else {
        family
    }
}
