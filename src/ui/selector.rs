use std::rc::Rc;

use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, IndexPath, Selectable, Sizable, Size as ControlSize, StyleSized, WindowExt,
    button::Button,
    input,
    list::{List, ListDelegate, ListEvent, ListItem, ListState},
    popover::Popover,
};

use super::{Editor, FONT, drawing::text_run, icon, palette, theme::Palette};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Choice<V> {
    pub value: V,
    label: SharedString,
    display: Option<SharedString>,
    code: Option<&'static str>,
    glyph: Option<&'static str>,
}

impl<V> Choice<V> {
    pub fn new(value: V, label: impl Into<SharedString>) -> Self {
        Self {
            value,
            label: label.into(),
            display: None,
            code: None,
            glyph: None,
        }
    }

    pub fn display(mut self, display: impl Into<SharedString>) -> Self {
        self.display = Some(display.into());
        self
    }

    pub fn code(mut self, code: &'static str) -> Self {
        self.code = Some(code);
        self
    }

    pub fn icon(mut self, glyph: &'static str) -> Self {
        self.glyph = Some(glyph);
        self
    }
}

impl<V> Choice<V> {
    fn matches(&self, query: &str) -> bool {
        self.label.to_lowercase().contains(query)
            || self.code.is_some_and(|code| code.contains(query))
    }

    fn row(&self, checked: bool, cx: &App) -> impl IntoElement {
        let p = palette(cx);
        div()
            .flex()
            .w_full()
            .items_center()
            .gap(px(7.0))
            .when_some(self.glyph, |row, glyph| {
                row.child(icon(glyph).xsmall().text_color(rgb(p.muted)))
            })
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .child(self.label.clone()),
            )
            .when_some(self.code, |row, code| {
                row.child(div().flex_none().text_color(rgb(p.muted)).child(code))
            })
            .child(div().w(px(14.0)).flex_none().when(checked, |mark| {
                mark.child(icon("check").xsmall().text_color(rgb(p.accent_text())))
            }))
    }
}

type Groups<V> = Vec<(&'static str, Vec<Choice<V>>)>;
type OnSelect<V> = Rc<dyn Fn(V, &mut Editor, &mut Window, &mut Context<Editor>)>;

struct SearchFocus(WeakFocusHandle);
impl Global for SearchFocus {}

pub(super) fn search_has_focus(window: &Window, cx: &App) -> bool {
    cx.try_global::<SearchFocus>()
        .and_then(|search| search.0.upgrade())
        .is_some_and(|search| search.is_focused(window))
}

struct Model<V: Clone + Eq + 'static> {
    menu: Option<OpenMenu<V>>,
    trigger_focus: FocusHandle,
}

struct OpenMenu<V: Clone + Eq + 'static> {
    list: Entity<ListState<Options<V>>>,
    _subscription: Subscription,
}

struct Options<V> {
    groups: Groups<V>,
    matches: Groups<V>,
    selected: Option<V>,
}

impl<V: Clone + Eq + 'static> ListDelegate for Options<V> {
    type Item = ListItem;

    fn sections_count(&self, _: &App) -> usize {
        self.matches.len()
    }

    fn items_count(&self, section: usize, _: &App) -> usize {
        self.matches.get(section).map_or(0, |(_, rows)| rows.len())
    }

    fn render_section_header(
        &mut self,
        section: usize,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<impl IntoElement> {
        let title = self.matches.get(section)?.0;
        if title.is_empty() {
            return None;
        }
        let p = palette(cx);
        Some(
            div()
                .px(px(8.0))
                .pt(px(4.0))
                .pb(px(2.0))
                .border_t_1()
                .border_color(if section == 0 {
                    transparent_black()
                } else {
                    rgb(p.line).into()
                })
                .text_size(px(11.0))
                .text_color(rgb(p.muted))
                .child(title),
        )
    }

    fn render_item(
        &mut self,
        ix: IndexPath,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<ListItem> {
        let choice = self.matches.get(ix.section)?.1.get(ix.row)?;
        Some(
            ListItem::new(ix.row)
                .child(choice.row(self.selected.as_ref() == Some(&choice.value), cx)),
        )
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
        let query = query.to_lowercase();
        self.matches = self
            .groups
            .iter()
            .filter_map(|(title, rows)| {
                let choices: Vec<_> = rows
                    .iter()
                    .filter(|choice| choice.matches(&query))
                    .cloned()
                    .collect();
                (!choices.is_empty()).then_some((*title, choices))
            })
            .collect();
        cx.notify();
        Task::ready(())
    }
}

#[derive(IntoElement)]
pub(super) struct Selector<V: Clone + Eq + 'static> {
    id: &'static str,
    placeholder: SharedString,
    groups: Groups<V>,
    selected: Option<V>,
    target: WeakEntity<Editor>,
    on_select: OnSelect<V>,
    menu_width: Option<Pixels>,
    width: Option<Pixels>,
    fit_to_label: bool,
    height: Pixels,
    disabled: bool,
    glyph: Option<&'static str>,
}

impl<V: Clone + Eq + 'static> Selector<V> {
    pub fn new(
        id: &'static str,
        placeholder: impl Into<SharedString>,
        target: WeakEntity<Editor>,
        on_select: impl Fn(V, &mut Editor, &mut Window, &mut Context<Editor>) + 'static,
    ) -> Self {
        Self {
            id,
            placeholder: placeholder.into(),
            groups: Vec::new(),
            selected: None,
            target,
            on_select: Rc::new(on_select),
            menu_width: None,
            width: None,
            fit_to_label: false,
            height: px(28.0),
            disabled: false,
            glyph: None,
        }
    }

    pub fn group(mut self, title: &'static str, choices: Vec<Choice<V>>) -> Self {
        if !choices.is_empty() {
            self.groups.push((title, choices));
        }
        self
    }

    pub fn selected(mut self, value: Option<V>) -> Self {
        self.selected = value;
        self
    }

    pub fn menu_width(mut self, width: Pixels) -> Self {
        self.menu_width = Some(width);
        self
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = Some(width);
        self
    }

    pub fn fit_width(mut self, maximum: Pixels) -> Self {
        self.width = Some(maximum);
        self.fit_to_label = true;
        self
    }

    pub fn height(mut self, height: Pixels) -> Self {
        self.height = height;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn icon(mut self, glyph: &'static str) -> Self {
        self.glyph = Some(glyph);
        self
    }
}

impl<V: Clone + Eq + 'static> Selector<V> {
    fn open_list(
        model: &Entity<Model<V>>,
        groups: &Groups<V>,
        selected: Option<V>,
        target: &WeakEntity<Editor>,
        on_select: &OnSelect<V>,
        window: &mut Window,
        cx: &mut App,
    ) {
        model.update(cx, |model, cx| {
            let options = Options {
                groups: groups.clone(),
                matches: groups.clone(),
                selected,
            };
            let list = cx.new(|cx| ListState::new(options, window, cx).searchable(true));
            let target = target.clone();
            let on_select = on_select.clone();
            let subscription =
                cx.subscribe_in(&list, window, move |model, list, event, window, cx| {
                    let value = match event {
                        ListEvent::Confirm(ix) => list
                            .read(cx)
                            .delegate()
                            .matches
                            .get(ix.section)
                            .and_then(|(_, rows)| rows.get(ix.row))
                            .map(|choice| choice.value.clone()),
                        ListEvent::Cancel => None,
                        _ => return,
                    };
                    model.menu = None;
                    model.trigger_focus.focus(window);
                    cx.notify();
                    if let Some(value) = value {
                        let _ =
                            target.update(cx, |editor, cx| on_select(value, editor, window, cx));
                    }
                });
            let focus_list = list.downgrade();
            window.on_next_frame(move |window, cx| {
                if let Some(list) = focus_list.upgrade() {
                    cx.set_global(SearchFocus(list.focus_handle(cx).downgrade()));
                    list.update(cx, |list, cx| list.focus(window, cx));
                }
            });
            model.menu = Some(OpenMenu {
                list,
                _subscription: subscription,
            });
            cx.notify();
        });
    }
}

pub(super) fn picker_list<D: ListDelegate>(
    list: &Entity<ListState<D>>,
    placeholder: &'static str,
    editor: WeakEntity<Editor>,
    cx: &App,
) -> impl IntoElement {
    let focus = list.focus_handle(cx);
    div()
        .relative()
        .child(
            List::new(list)
                .small()
                .max_h(px(260.0))
                .search_placeholder(placeholder),
        )
        // Popover is already deferred. Route the search input's menu through the
        // editor instead of letting Input defer another draw inside the popover.
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .w_full()
                .input_h(ControlSize::Small)
                .capture_any_mouse_down(move |event, window, cx| {
                    if event.button != MouseButton::Right {
                        return;
                    }
                    cx.stop_propagation();
                    let focus = focus.clone();
                    let selected = window
                        .focused_input(cx)
                        .filter(|input| input.focus_handle(cx) == focus)
                        .and_then(|input| super::text_input::selection(&input, window, cx))
                        .is_some_and(|range| !range.is_empty());
                    let paste = cx.read_from_clipboard().is_some();
                    let _ = editor.update(cx, |editor, cx| {
                        editor.open_context_menu(
                            event.position,
                            window,
                            cx,
                            move |menu, _, _, _| {
                                menu.action_context(focus)
                                    .menu_with_enable("Cut", Box::new(input::Cut), selected)
                                    .menu_with_enable("Copy", Box::new(input::Copy), selected)
                                    .menu_with_enable("Paste", Box::new(input::Paste), paste)
                                    .separator()
                                    .menu("Select All", Box::new(input::SelectAll))
                            },
                        );
                    });
                }),
        )
}

impl<V: Clone + Eq + 'static> RenderOnce for Selector<V> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = palette(cx);
        let font = font(FONT);
        let font_size = px(13.0);
        let title = self
            .selected
            .as_ref()
            .and_then(|value| {
                let choice = self
                    .groups
                    .iter()
                    .flat_map(|(_, rows)| rows)
                    .find(|choice| &choice.value == value)?;
                Some(choice.display.as_ref().unwrap_or(&choice.label))
            })
            .unwrap_or(&self.placeholder);
        let label_padding = if self.glyph.is_some() { 52.0 } else { 31.0 };
        let width = self.width.map(|limit| {
            if !self.fit_to_label {
                return limit;
            }
            let run = text_run(title.len(), font.clone(), rgb(p.text).into());
            let line = window
                .text_system()
                .shape_line(title.clone(), font_size, &[run], None);
            (line.width + px(label_padding + 5.0)).clamp(px(96.0), limit)
        });
        let title = if let Some(width) = width {
            let mut runs = vec![text_run(title.len(), font.clone(), rgb(p.text).into())];
            cx.text_system()
                .line_wrapper(font, font_size)
                .truncate_line(title.clone(), width - px(label_padding), "…", &mut runs)
        } else {
            title.clone()
        };
        let width_menu = self.menu_width.unwrap_or(width.unwrap_or(px(352.0)));
        let model = window.use_keyed_state((self.id, 0_usize), cx, |_, cx| Model::<V> {
            menu: None,
            trigger_focus: cx.focus_handle().tab_stop(true),
        });
        let focus = model.read(cx).trigger_focus.clone();
        let list = model.read(cx).menu.as_ref().map(|menu| menu.list.clone());
        let enabled = !self.disabled && !self.groups.is_empty();
        let groups = self.groups;
        let selected = self.selected;
        let editor = self.target.clone();
        let target = self.target;
        let on_select = self.on_select;
        let show = {
            let model = model.clone();
            move |window: &mut Window, cx: &mut App| {
                if enabled {
                    Self::open_list(
                        &model,
                        &groups,
                        selected.clone(),
                        &target,
                        &on_select,
                        window,
                        cx,
                    );
                }
            }
        };
        let mut trigger = SelectorTrigger::new(
            Button::new(self.id)
                .small()
                .compact()
                .outline()
                .w_full()
                .h(self.height)
                .track_focus(&focus)
                .disabled(!enabled),
            title,
            p,
        );
        trigger.glyph = self.glyph;
        let open = enabled && list.is_some();
        let show = Rc::new(show);
        let keyboard = show.clone();
        div()
            .h(self.height)
            .when_some(width, |field, width| field.w(width))
            .when(width.is_none(), |field| field.w_full())
            .child(
                Popover::new(self.id)
                    .trigger(SelectorTrigger {
                        button: trigger.button.on_click(move |event, window, cx| {
                            if matches!(event, ClickEvent::Keyboard(_)) {
                                keyboard(window, cx);
                            }
                        }),
                        ..trigger
                    })
                    .open(open)
                    .overlay_closable(
                        !open
                            || editor
                                .read_with(cx, |editor, _| editor.cue_popup.is_none())
                                .unwrap_or(true),
                    )
                    .on_open_change(move |open, window, cx| {
                        if *open {
                            show(window, cx);
                        } else {
                            model.update(cx, |model, cx| {
                                model.menu = None;
                                cx.notify();
                            });
                        }
                    })
                    .p(px(4.0))
                    .content(move |_, _, cx| {
                        div().w(width_menu).children(
                            list.as_ref()
                                .map(|list| picker_list(list, "Search…", editor.clone(), cx)),
                        )
                    }),
            )
    }
}

#[derive(IntoElement)]
pub(super) struct SelectorTrigger {
    button: Button,
    label: SharedString,
    palette: Palette,
    glyph: Option<&'static str>,
}

impl SelectorTrigger {
    pub fn new(button: Button, label: impl Into<SharedString>, palette: Palette) -> Self {
        Self {
            button,
            label: label.into(),
            palette,
            glyph: None,
        }
    }
}

impl Selectable for SelectorTrigger {
    fn selected(mut self, selected: bool) -> Self {
        self.button = self.button.selected(selected);
        self
    }

    fn is_selected(&self) -> bool {
        self.button.is_selected()
    }
}

impl RenderOnce for SelectorTrigger {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        div().relative().child(self.button).child(
            div()
                .absolute()
                .inset_0()
                .px(px(9.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .when_some(self.glyph, |row, glyph| {
                    row.child(icon(glyph).xsmall().text_color(rgb(self.palette.text)))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.0))
                        .text_color(rgb(self.palette.text))
                        .child(self.label),
                )
                .child(
                    icon("chevron-down")
                        .xsmall()
                        .text_color(rgb(self.palette.muted)),
                ),
        )
    }
}
