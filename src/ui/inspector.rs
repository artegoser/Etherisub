use std::time::{Duration, Instant};

use gpui::{prelude::*, *};
use gpui_component::IndexPath;
use gpui_component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState};
use gpui_component::{Disableable, Sizable};

use super::scrolling::{ScrollThumb, THUMB_TARGET};
use super::theme::{Palette, palette};
use super::{Editor, MONO, button, button_label, icon};
use crate::model::{Cue, Property, Value, parse_time, timecode};

const FORM_WIDTH: f32 = 420.0;
const FORM_PADDING: f32 = 12.0;
const SCROLL_PADDING: f32 = THUMB_TARGET + 4.0;
pub(super) const MAX_WIDTH: f32 = FORM_WIDTH + FORM_PADDING + SCROLL_PADDING + 1.0;
const VALUE_WIDTH: f32 = 82.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Text,
    Start,
    End,
    Layer,
    Actor,
    Effect,
    Value(Property),
}

#[derive(Clone)]
struct FontFamily(SharedString);

impl SelectItem for FontFamily {
    type Value = SharedString;

    fn title(&self) -> SharedString {
        if self.0.is_empty() {
            "System sans".into()
        } else {
            self.0.clone()
        }
    }

    fn value(&self) -> &SharedString {
        &self.0
    }
}

struct ValueDrag {
    property: Property,
    cue: u64,
    value: f64,
    x: Pixels,
    edge: Option<Edge>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edge {
    Left,
    Right,
}

impl Edge {
    fn at(x: Pixels, previous_x: Pixels, width: Pixels, current: Option<Self>) -> Option<Self> {
        let margin = px(12.0).min(width / 4.0);
        if x <= margin && (x < previous_x || x == previous_x && current == Some(Self::Left)) {
            Some(Self::Left)
        } else if x >= width - margin
            && (x > previous_x || x == previous_x && current == Some(Self::Right))
        {
            Some(Self::Right)
        } else {
            None
        }
    }

    fn delta(self, elapsed: Duration) -> f64 {
        let distance = elapsed.as_secs_f64() * 300.0;
        match self {
            Self::Left => -distance,
            Self::Right => distance,
        }
    }
}

pub struct Inspector {
    inputs: Vec<(Field, Entity<InputState>)>,
    font: Entity<SelectState<SearchableVec<FontFamily>>>,
    families: Vec<FontFamily>,
    colors: [Entity<ColorPickerState>; 4],
    _subscriptions: Vec<Subscription>,
    advanced: bool,
    scroll: ScrollHandle,
    thumb: ScrollThumb,
    value_drag: Option<ValueDrag>,
    edge_repeat: Option<Task<()>>,
}

impl Inspector {
    pub(super) fn scrubbing(&self) -> bool {
        self.value_drag.is_some()
    }

    pub(super) fn cancel_scroll_drag(&self) {
        self.thumb.cancel();
    }

    pub fn new(window: &mut Window, cx: &mut Context<Editor>) -> Self {
        let fields = [
            Field::Text,
            Field::Start,
            Field::End,
            Field::Layer,
            Field::Actor,
            Field::Effect,
        ]
        .into_iter()
        .chain(
            Property::TRANSFORM
                .iter()
                .chain(Property::TYPE)
                .chain(Property::EFFECTS)
                .chain(Property::CLIP)
                .copied()
                .map(Field::Value),
        );
        let mut subscriptions = Vec::new();
        let inputs = fields
            .map(|field| {
                let state = cx.new(|cx| {
                    let state = InputState::new(window, cx);
                    if field == Field::Text {
                        state.multi_line(true).rows(3).placeholder("Subtitle text")
                    } else {
                        state
                    }
                });
                subscriptions.push(cx.subscribe_in(
                    &state,
                    window,
                    move |editor, state, event, window, cx| match event {
                        InputEvent::Focus if field == Field::Text => editor.typing_text = true,
                        InputEvent::Blur if field == Field::Text => {
                            editor.typing_text = false;
                            editor.finish_history();
                        }
                        InputEvent::Change if field == Field::Text => {
                            let value = state.read(cx).value();
                            if let Some(cue) = editor.cue_mut()
                                && cue.text != value.as_str()
                            {
                                cue.text = value.to_string();
                                editor.note_change(cx);
                            }
                        }
                        InputEvent::PressEnter { .. } | InputEvent::Blur
                            if field != Field::Text =>
                        {
                            editor.commit_field(field, &state.read(cx).value(), window, cx);
                        }
                        _ => {}
                    },
                ));
                (field, state)
            })
            .collect();
        let mut families = vec![FontFamily(SharedString::default())];
        families.extend(
            cx.text_system()
                .all_font_names()
                .into_iter()
                .filter(|font| !font.is_empty() && !font.starts_with('.'))
                .map(|font| FontFamily(font.into())),
        );
        let font = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(families.clone()),
                Some(IndexPath::default()),
                window,
                cx,
            )
            .searchable(true)
        });
        subscriptions.push(cx.subscribe_in(
            &font,
            window,
            |editor, _, event: &SelectEvent<SearchableVec<FontFamily>>, _, cx| {
                if let SelectEvent::Confirm(Some(family)) = event
                    && let Some(cue) = editor.cue_mut()
                    && cue.font != family.as_ref()
                {
                    cue.font = family.to_string();
                    editor.note_change(cx);
                }
            },
        ));
        let colors = Property::COLORS.map(|property| {
            let state = cx.new(|cx| ColorPickerState::new(window, cx));
            subscriptions.push(cx.subscribe_in(
                &state,
                window,
                move |editor, _, event, _window, cx| {
                    if let ColorPickerEvent::Change(Some(color)) = event {
                        let Rgba { r, g, b, .. } = Rgba::from(*color);
                        let time = editor.time;
                        let auto_key = editor.auto_key;
                        if let Some(cue) = editor.cue_mut() {
                            cue.set(
                                property,
                                time,
                                Value::Rgb([r, g, b].map(|v| (f64::from(v) * 255.0).round())),
                                auto_key,
                            );
                            editor.choose_property(property, cx);
                            editor.note_change(cx);
                        }
                    }
                },
            ));
            state
        });
        Self {
            inputs,
            font,
            families,
            colors,
            _subscriptions: subscriptions,
            advanced: false,
            scroll: ScrollHandle::new(),
            thumb: Default::default(),
            value_drag: None,
            edge_repeat: None,
        }
    }

    fn field(&self, field: Field) -> &Entity<InputState> {
        &self
            .inputs
            .iter()
            .find(|(key, _)| *key == field)
            .expect("input field")
            .1
    }

    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.font
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx)
            || self
                .inputs
                .iter()
                .any(|(_, state)| state.read(cx).focus_handle(cx).is_focused(window))
    }

    pub fn focus_text(&self, window: &mut Window, cx: &mut App) {
        self.field(Field::Text)
            .update(cx, |input, cx| input.focus(window, cx));
    }

    pub fn sync(
        &self,
        cue: Option<&Cue>,
        time: f64,
        force: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(cue) = cue else { return };
        if force
            && self
                .font
                .read(cx)
                .selected_value()
                .is_none_or(|family| family.as_ref() != cue.font)
        {
            let selected: SharedString = cue.font.clone().into();
            let mut families = self.families.clone();
            if !families.iter().any(|family| family.0 == selected) {
                families.insert(1, FontFamily(selected.clone()));
            }
            self.font.update(cx, |state, cx| {
                state.set_items(SearchableVec::new(families), window, cx);
                state.set_selected_value(&selected, window, cx);
            });
        }
        for (field, input) in &self.inputs {
            if !force
                && (matches!(field, Field::Text | Field::Actor | Field::Effect)
                    || input.read(cx).focus_handle(cx).is_focused(window))
            {
                continue;
            }
            let value = match *field {
                Field::Text => cue.text.clone(),
                Field::Start => timecode(cue.start, '.', 3),
                Field::End => timecode(cue.end, '.', 3),
                Field::Layer => cue.layer.to_string(),
                Field::Actor => cue.layout.actor.clone(),
                Field::Effect => cue.layout.effect.clone(),
                Field::Value(property) => format_value(property, cue.sample(property, time)),
            };
            if input.read(cx).value().as_str() != value {
                input.update(cx, |state, cx| state.set_value(value, window, cx));
            }
        }
        for (state, fields) in self.colors.iter().zip(Property::COLORS) {
            let [r, g, b] = cue.color(fields, time);
            let color = Hsla::from(rgb(u32::from_be_bytes([0, r, g, b])));
            if state.read(cx).value() != Some(color) {
                state.update(cx, |state, cx| state.set_value(color, window, cx));
            }
        }
    }

    fn input(&self, field: Field) -> Input {
        Input::new(self.field(field)).tab_index(0)
    }
}

impl Editor {
    fn begin_property_scrub(
        &mut self,
        property: Property,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.cue().is_none() {
            return;
        }
        if self.clock.is_some() {
            self.toggle_play(window, cx);
        }
        let cue = self.cue().unwrap();
        self.inspector.value_drag = Some(ValueDrag {
            property,
            cue: cue.id,
            value: cue.sample(property, self.time),
            x: event.position.x,
            edge: None,
        });
        self.focus.focus(window);
        self.choose_property(property, cx);
        cx.stop_propagation();
        window.prevent_default();
    }

    pub(super) fn move_property_scrub(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(drag) = self.inspector.value_drag.as_mut() else {
            return false;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.finish_property_scrub(cx);
            return false;
        }

        let width = window.viewport_size().width;
        let x = event.position.x;
        let previous = std::mem::replace(&mut drag.x, x);
        let inside = |x: Pixels| x.clamp(px(0.0), width);
        let delta = f64::from(f32::from(inside(x) - inside(previous)));
        let edge = Edge::at(x, previous, width, drag.edge);
        if edge != drag.edge {
            drag.edge = edge;
            self.inspector.edge_repeat = edge.map(|edge| {
                cx.spawn_in(window, async move |editor, cx| {
                    let executor = cx.background_executor().clone();
                    let delay = Duration::from_millis(140);
                    let mut previous = Instant::now() + delay;
                    executor.timer(delay).await;
                    loop {
                        executor.timer(Duration::from_millis(16)).await;
                        let now = Instant::now();
                        let delta = edge.delta(now.saturating_duration_since(previous));
                        previous = now;
                        if !matches!(
                            editor.update_in(cx, |editor, window, cx| {
                                editor.apply_property_scrub(delta, window, cx)
                            }),
                            Ok(true)
                        ) {
                            break;
                        }
                    }
                })
            });
        }
        self.apply_property_scrub(delta, window, cx);
        true
    }

    fn apply_property_scrub(
        &mut self,
        delta: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(drag) = self.inspector.value_drag.as_mut() else {
            return false;
        };
        if delta == 0.0 || self.selected != Some(drag.cue) {
            return false;
        }
        let property = drag.property;
        let step = if property.is_percent() {
            0.0025
        } else if matches!(property, Property::ShearX | Property::ShearY) {
            0.01
        } else {
            0.25
        };
        let next = property.clamp(drag.value + delta * step);
        if next == drag.value {
            return false;
        }
        drag.value = next;
        self.set_value(property, next, cx);
        if let Some(cue) = self.cue() {
            for edited in std::iter::once(property)
                .chain((property == Property::Width).then_some(Property::X))
            {
                let value = format_value(edited, cue.sample(edited, self.time));
                let input = self.inspector.field(Field::Value(edited));
                if input.read(cx).value().as_str() != value {
                    input.update(cx, |state, cx| state.set_value(value, window, cx));
                }
            }
        }
        true
    }

    pub(super) fn finish_property_scrub(&mut self, cx: &mut Context<Self>) {
        if self.inspector.value_drag.take().is_some() {
            self.inspector.edge_repeat = None;
            self.finish_history();
            cx.notify();
        }
    }

    fn commit_field(
        &mut self,
        field: Field,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reject = match field {
            Field::Start | Field::End => {
                let time = parse_time(value);
                if let Some(cue) = self.cue_mut() {
                    let old = if field == Field::Start {
                        cue.start
                    } else {
                        cue.end
                    };
                    // Displayed timecodes are rounded to milliseconds.
                    let unchanged = time.is_some_and(|time| (time - old).abs() < 0.0005);
                    if unchanged {
                        false
                    } else if let Some(time) = time.filter(|&time| {
                        field == Field::Start && time < cue.end
                            || field == Field::End && time > cue.start
                    }) {
                        if field == Field::Start {
                            cue.start = time;
                        } else {
                            cue.end = time;
                        }
                        self.note_change(cx);
                        false
                    } else {
                        true
                    }
                } else {
                    false
                }
            }
            Field::Actor | Field::Effect => {
                if let Some(cue) = self.cue_mut() {
                    let text = match field {
                        Field::Actor => &mut cue.layout.actor,
                        _ => &mut cue.layout.effect,
                    };
                    if *text != value.trim() {
                        *text = value.trim().to_owned();
                        self.note_change(cx);
                    }
                }
                false
            }
            Field::Layer => {
                if let Ok(layer) = value.trim().parse::<i32>() {
                    if let Some(cue) = self.cue_mut()
                        && cue.layer != layer
                    {
                        cue.layer = layer;
                        self.note_change(cx);
                    }
                    false
                } else {
                    true
                }
            }
            Field::Value(property) => {
                let display = value.trim().trim_end_matches('%').replace(',', ".");
                if let Ok(value) = display.parse::<f64>()
                    && value.is_finite()
                {
                    let value = if property.is_percent() {
                        value / 100.0
                    } else {
                        value
                    };
                    let value = property.clamp(value);
                    let precision = if property.is_percent() {
                        0.00005
                    } else {
                        0.005
                    };
                    if self.cue().is_some_and(|cue| {
                        (cue.sample(property, self.time) - value).abs() >= precision
                    }) {
                        self.choose_property(property, cx);
                        self.set_value(property, value, cx);
                    }
                    false
                } else {
                    true
                }
            }
            Field::Text => false,
        };
        if reject {
            self.report(
                if matches!(field, Field::Start | Field::End) {
                    "Enter a timecode with the end after the start"
                } else {
                    "Enter a numeric property value"
                },
                cx,
            );
        } else {
            self.inspector
                .sync(self.cue(), self.time, false, window, cx);
        }
    }

    pub(super) fn inspector_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let selected = self.cue();
        let header = div()
            .flex()
            .justify_between()
            .items_center()
            .px(px(15.0))
            .h(px(39.0))
            .flex_none()
            .border_b_1()
            .border_color(rgb(p.line))
            .font_weight(FontWeight::SEMIBOLD)
            .child("Properties")
            .when_some(selected, |header, cue| {
                header.child(
                    div()
                        .text_color(rgb(p.muted))
                        .font_family(MONO)
                        .text_size(px(11.0))
                        .child(format!("Cue {}", cue.id)),
                )
            });
        let content = if let Some(cue) = selected {
            let emphasis =
                |id, label, active, field: fn(&mut Cue) -> &mut bool, cx: &mut Context<Self>| {
                    choice_button(id, label, active, p, cx).on_click(cx.listener(
                        move |this, _, _, cx| {
                            if let Some(cue) = this.cue_mut() {
                                let value = field(cue);
                                *value = !*value;
                                this.note_change(cx);
                            }
                        },
                    ))
                };
            div()
                .id("properties")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&self.inspector.scroll)
                .p(px(FORM_PADDING))
                .pr(px(SCROLL_PADDING))
                .child(
                    div()
                        .w_full()
                        .max_w(px(FORM_WIDTH))
                        .mx_auto()
                        .child(
                            section("Text & timing", p)
                                .border_t_0()
                                .pt_0()
                                .child(self.inspector.input(Field::Text).h(px(72.0)))
                                .child(
                                    div()
                                        .flex()
                                        .gap(px(8.0))
                                        .child(time_field(
                                            "Start",
                                            self.inspector.input(Field::Start),
                                            p,
                                        ))
                                        .child(time_field(
                                            "End",
                                            self.inspector.input(Field::End),
                                            p,
                                        )),
                                ),
                        )
                        .child(
                            section("Typography", p)
                                .child(
                                    Select::new(&self.inspector.font)
                                        .w_full()
                                        .placeholder("Font family")
                                        .search_placeholder("Find a font"),
                                )
                                .child(div().flex().gap(px(5.0)).children([
                                    emphasis(
                                        "bold",
                                        div().font_weight(FontWeight::BOLD).child("Bold"),
                                        cue.bold,
                                        |cue| &mut cue.bold,
                                        cx,
                                    ),
                                    emphasis(
                                        "italic",
                                        div().italic().child("Italic"),
                                        cue.italic,
                                        |cue| &mut cue.italic,
                                        cx,
                                    ),
                                    emphasis(
                                        "underline",
                                        div().underline().child("Underline"),
                                        cue.underline,
                                        |cue| &mut cue.underline,
                                        cx,
                                    ),
                                    emphasis(
                                        "strike",
                                        div().line_through().child("Strike"),
                                        cue.strike,
                                        |cue| &mut cue.strike,
                                        cx,
                                    ),
                                ]))
                                .child(self.property_row(cue, Property::Size, cx))
                                .child(self.property_row(cue, Property::FillColor, cx)),
                        )
                        .child(
                            section("Layout", p)
                                .children(
                                    [Property::X, Property::Y, Property::Width]
                                        .map(|property| self.property_row(cue, property, cx)),
                                )
                                .child(self.alignment_controls(cue, cx))
                                .child(
                                    div()
                                        .flex()
                                        .gap(px(6.0))
                                        .pt(px(4.0))
                                        .child(
                                            button(
                                                "center-in-frame",
                                                "Center in frame",
                                                false,
                                                cx.listener(|this, _, window, cx| {
                                                    this.change_placement(false, window, cx)
                                                }),
                                                cx,
                                            )
                                            .flex_1()
                                            .px(px(5.0))
                                            .border_1()
                                            .border_color(rgb(p.line)),
                                        )
                                        .child(
                                            button(
                                                "reset-placement",
                                                "Reset placement",
                                                false,
                                                cx.listener(|this, _, window, cx| {
                                                    this.change_placement(true, window, cx)
                                                }),
                                                cx,
                                            )
                                            .flex_1()
                                            .px(px(5.0))
                                            .border_1()
                                            .border_color(rgb(p.line)),
                                        ),
                                ),
                        )
                        .child(
                            section("Appearance", p)
                                .child(self.property_row(cue, Property::StrokeColor, cx))
                                .children(
                                    [Property::Outline, Property::Opacity]
                                        .map(|property| self.property_row(cue, property, cx)),
                                ),
                        )
                        .child(
                            section_frame(p)
                                .child(
                                    div().flex().child(
                                        Button::new("advanced-properties")
                                            .small()
                                            .ghost()
                                            .w_full()
                                            .justify_start()
                                            .px(px(6.0))
                                            .icon(
                                                icon(if self.inspector.advanced {
                                                    "chevron-down"
                                                } else {
                                                    "chevron-right"
                                                })
                                                .text_color(rgb(p.muted)),
                                            )
                                            .child(button_label("Advanced", p.text))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.inspector.advanced = !this.inspector.advanced;
                                                cx.notify();
                                            })),
                                    ),
                                )
                                .when(self.inspector.advanced, |element| {
                                    element
                                        .child(
                                            section("Text and metadata", p)
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_wrap()
                                                        .gap(px(5.0))
                                                        .child(button(
                                                            "wrap",
                                                            format!(
                                                                "Wrap: {}",
                                                                [
                                                                    "Smart top",
                                                                    "Word",
                                                                    "Manual",
                                                                    "Smart bottom"
                                                                ][usize::from(
                                                                    cue.layout.wrap.min(3)
                                                                )]
                                                            ),
                                                            false,
                                                            cx.listener(|this, _, _, cx| {
                                                                if let Some(cue) = this.cue_mut() {
                                                                    cue.layout.wrap =
                                                                        (cue.layout.wrap + 1) % 4;
                                                                    this.note_change(cx);
                                                                }
                                                            }),
                                                            cx,
                                                        ))
                                                        .child(button(
                                                            "border-style",
                                                            if cue.layout.border_style == 3 {
                                                                "Box"
                                                            } else {
                                                                "Outline"
                                                            },
                                                            false,
                                                            cx.listener(|this, _, _, cx| {
                                                                if let Some(cue) = this.cue_mut() {
                                                                    cue.layout.border_style =
                                                                        if cue.layout.border_style
                                                                            == 3
                                                                        {
                                                                            1
                                                                        } else {
                                                                            3
                                                                        };
                                                                    this.note_change(cx);
                                                                }
                                                            }),
                                                            cx,
                                                        )),
                                                )
                                                .child(time_field(
                                                    "Layer",
                                                    self.inspector.input(Field::Layer),
                                                    p,
                                                ))
                                                .child(time_field(
                                                    "Speaker",
                                                    self.inspector.input(Field::Actor),
                                                    p,
                                                ))
                                                .child(time_field(
                                                    "ASS effect",
                                                    self.inspector.input(Field::Effect),
                                                    p,
                                                )),
                                        )
                                        .child(
                                            section("Advanced transform", p).children(
                                                Property::TRANSFORM[3..]
                                                    .iter()
                                                    .copied()
                                                    .map(|p| self.property_row(cue, p, cx)),
                                            ),
                                        )
                                        .child(
                                            section("Clipping", p)
                                                .children(
                                                    Property::CLIP
                                                        .iter()
                                                        .copied()
                                                        .map(|p| self.property_row(cue, p, cx)),
                                                )
                                                .child(button(
                                                    "invert-clip",
                                                    "Invert clip",
                                                    cue.layout.inverse_clip,
                                                    cx.listener(|this, _, _, cx| {
                                                        if let Some(cue) = this.cue_mut() {
                                                            cue.layout.inverse_clip =
                                                                !cue.layout.inverse_clip;
                                                            this.note_change(cx);
                                                        }
                                                    }),
                                                    cx,
                                                ))
                                                .child(button(
                                                    "clear-clip",
                                                    "Clear clip",
                                                    false,
                                                    cx.listener(|this, _, _, cx| {
                                                        if let Some(cue) = this.cue_mut() {
                                                            cue.layout.inverse_clip = false;
                                                            for property in Property::CLIP {
                                                                cue.tracks.remove(property);
                                                            }
                                                            this.key = None;
                                                            this.note_change(cx);
                                                        }
                                                    }),
                                                    cx,
                                                )),
                                        )
                                        .child(
                                            section("Advanced style", p)
                                                .child(self.property_row(
                                                    cue,
                                                    Property::SecondaryColor,
                                                    cx,
                                                ))
                                                .child(self.property_row(
                                                    cue,
                                                    Property::ShadowColor,
                                                    cx,
                                                ))
                                                .child(self.property_row(
                                                    cue,
                                                    Property::Spacing,
                                                    cx,
                                                ))
                                                .children(
                                                    Property::EFFECTS[2..]
                                                        .iter()
                                                        .copied()
                                                        .map(|p| self.property_row(cue, p, cx)),
                                                ),
                                        )
                                }),
                        )
                        .child(
                            div().flex().child(
                                Button::new("remove-cue")
                                    .small()
                                    .px(px(6.0))
                                    .custom(
                                        ButtonCustomVariant::new(cx)
                                            .foreground(rgb(p.danger).into())
                                            .hover(rgb(p.danger_bg()).into())
                                            .active(rgb(p.danger_bg()).into()),
                                    )
                                    .icon(icon("trash").text_color(rgb(p.danger)))
                                    .child(button_label("Delete cue", p.danger))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.delete_cue(window, cx);
                                    })),
                            ),
                        ),
                )
                .into_any_element()
        } else {
            div()
                .p(px(16.0))
                .text_color(rgb(p.muted))
                .child("Select a subtitle to edit its properties.")
                .into_any_element()
        };
        div()
            .size_full()
            .min_w_0()
            .flex()
            .flex_col()
            .bg(rgb(p.panel))
            .border_l_1()
            .border_color(rgb(p.line))
            .child(header)
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .when(selected.is_some(), |panel| {
                        panel.child(self.wheel_scroll.scrollable(
                            self.inspector.scroll.clone(),
                            cx.entity_id(),
                            |_| {},
                        ))
                    })
                    .child(content)
                    .when(selected.is_some(), |panel| {
                        panel.child(self.inspector.thumb.vertical(
                            self.inspector.scroll.clone(),
                            cx.entity_id(),
                            |_| {},
                        ))
                    }),
            )
    }

    fn change_placement(&mut self, reset: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (time, auto_key) = (self.time, self.auto_key);
        if let Some(cue) = self.cue_mut() {
            if reset {
                cue.reset_placement();
            } else {
                cue.center_in_frame(time, auto_key);
            }
            self.key = None;
            self.graph_range = None;
            self.note_change(cx);
            self.inspector.sync(self.cue(), self.time, true, window, cx);
        }
    }

    fn alignment_controls(&self, cue: &Cue, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let alignment = cue.layout.alignment.clamp(1, 9) - 1;
        let group = |label: &'static str, choices: [(&'static str, &'static str, u8); 3]| {
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .w(px(69.0))
                        .flex_none()
                        .text_color(rgb(p.muted))
                        .text_size(px(11.0))
                        .child(label),
                )
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(3.0))
                        .children(choices.map(|(id, label, value)| {
                            choice_button(id, div().child(label), alignment == value, p, cx)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(cue) = this.cue_mut() {
                                        cue.layout.alignment = value + 1;
                                        this.note_change(cx);
                                    }
                                }))
                        })),
                )
        };
        let horizontal = (alignment / 3) * 3;
        let vertical = alignment % 3;
        div()
            .flex()
            .flex_col()
            .gap(px(5.0))
            .pt(px(3.0))
            .child(group(
                "Align text",
                [
                    ("align-left", "Left", horizontal),
                    ("align-center", "Center", horizontal + 1),
                    ("align-right", "Right", horizontal + 2),
                ],
            ))
            .child(group(
                "Anchor",
                [
                    ("anchor-top", "Top", vertical + 6),
                    ("anchor-middle", "Middle", vertical + 3),
                    ("anchor-bottom", "Bottom", vertical),
                ],
            ))
    }

    fn property_row(&self, cue: &Cue, property: Property, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = palette(cx);
        let active = self.property == property;
        let key_here = self.key_at_frame(property, self.time).is_some();
        let toggle_enabled = key_here || (cue.start..=cue.end).contains(&self.time);
        let key_button = |action, glyph, label, enabled: bool| {
            Button::new((action, property as usize))
                .small()
                .ghost()
                .w(px(20.0))
                .px(px(0.0))
                .icon(icon(glyph))
                .disabled(!enabled)
                .tooltip(label)
        };
        let unit = if property.is_percent() {
            "%"
        } else if matches!(
            property,
            Property::Size
                | Property::Outline
                | Property::OutlineX
                | Property::OutlineY
                | Property::ShadowX
                | Property::ShadowY
                | Property::Spacing
                | Property::Blur
        ) {
            "px"
        } else if matches!(
            property,
            Property::RotationX | Property::RotationY | Property::RotationZ
        ) {
            "°"
        } else {
            ""
        };
        let input = if let Some(index) = Property::COLORS.iter().position(|&p| p == property) {
            div()
                .rounded(px(5.0))
                .border_1()
                .border_color(rgb(p.line))
                .child(
                    ColorPicker::new(&self.inspector.colors[index])
                        .anchor(Corner::TopRight)
                        .small(),
                )
                .into_any_element()
        } else {
            self.inspector
                .input(Field::Value(property))
                .small()
                .w_full()
                .suffix(
                    div()
                        .id(("scrub-value", property as usize))
                        .flex()
                        .items_center()
                        .h(px(20.0))
                        .text_size(px(10.0))
                        .text_color(rgb(p.muted))
                        .cursor(CursorStyle::ResizeLeftRight)
                        .hover(move |style| style.text_color(rgb(p.accent_text())))
                        .when_else(
                            unit.is_empty(),
                            |suffix| suffix.child(icon("arrows-move").size(px(11.0))),
                            |suffix| suffix.child(unit),
                        )
                        .capture_any_mouse_down(cx.listener(
                            move |this, event: &MouseDownEvent, window, cx| {
                                if event.button == MouseButton::Left {
                                    this.begin_property_scrub(property, event, window, cx);
                                }
                            },
                        )),
                )
                .into_any_element()
        };
        div()
            .id(("property-row", property as usize))
            .flex()
            .items_center()
            .min_h(px(30.0))
            .gap(px(6.0))
            .pr(px(4.0))
            .rounded(px(4.0))
            .bg(rgb(if active { p.selected() } else { p.panel }))
            .child(
                div()
                    .id(("property-label", property as usize))
                    .flex_1()
                    .min_w_0()
                    .h(px(26.0))
                    .flex()
                    .items_center()
                    .pl(px(7.0))
                    .cursor_pointer()
                    .truncate()
                    .text_size(px(12.0))
                    .text_color(rgb(if active { p.accent_text() } else { p.text }))
                    .hover(move |style| style.text_color(rgb(p.accent_text())))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.focus.focus(window);
                        this.choose_property(property, cx);
                    }))
                    .child(property.label()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_none()
                    .gap(px(1.0))
                    .child(
                        div()
                            .w(px(VALUE_WIDTH))
                            .flex_none()
                            .flex()
                            .justify_end()
                            .child(input)
                            .mr(px(4.0)),
                    )
                    .child(
                        key_button(
                            "previous-key",
                            "player-track-prev",
                            "Previous keyframe",
                            self.adjacent_key_target(property, false).is_some(),
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.focus.focus(window);
                                if this.property != property {
                                    this.choose_property(property, cx);
                                }
                                this.adjacent_key(false, window, cx);
                            },
                        )),
                    )
                    .child(
                        key_button(
                            "toggle-key",
                            if key_here {
                                "keyframe-filled"
                            } else {
                                "keyframe"
                            },
                            if key_here {
                                "Remove keyframe at playhead"
                            } else {
                                "Add keyframe at playhead"
                            },
                            toggle_enabled,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.focus.focus(window);
                                this.toggle_key(property, cx);
                            },
                        )),
                    )
                    .child(
                        key_button(
                            "next-key",
                            "player-track-next",
                            "Next keyframe",
                            self.adjacent_key_target(property, true).is_some(),
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.focus.focus(window);
                                if this.property != property {
                                    this.choose_property(property, cx);
                                }
                                this.adjacent_key(true, window, cx);
                            },
                        )),
                    ),
            )
    }
}

fn choice_button(id: &'static str, label: Div, active: bool, p: Palette, cx: &App) -> Button {
    let foreground = if active { p.accent_text() } else { p.text };
    let background = if active { p.selected() } else { p.base };
    let border = if active { p.accent } else { p.line };
    Button::new(id)
        .small()
        .w_0()
        .min_w_0()
        .flex_1()
        .h(px(27.0))
        .px(px(3.0))
        .custom(
            ButtonCustomVariant::new(cx)
                .color(rgb(background).into())
                .foreground(rgb(foreground).into())
                .border(rgb(border).into())
                .hover(rgb(if active { p.selected_hover() } else { p.field }).into())
                .active(rgb(p.selected_hover()).into()),
        )
        .child(
            label
                .flex_none()
                .text_size(px(12.0))
                .text_color(rgb(foreground)),
        )
}

fn section_frame(p: Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(7.0))
        .mb(px(14.0))
        .border_t_1()
        .border_color(rgb(p.line))
        .pt(px(14.0))
}

fn section(title: &'static str, p: Palette) -> Div {
    section_frame(p).child(
        div()
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(13.0))
            .text_color(rgb(p.text))
            .child(title),
    )
}

fn time_field(title: &'static str, input: Input, p: Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap(px(4.0))
        .child(
            div()
                .text_size(px(11.0))
                .text_color(rgb(p.muted))
                .child(title),
        )
        .child(input.small())
}

fn format_value(property: Property, value: f64) -> String {
    let value = if property.is_percent() {
        value * 100.0
    } else {
        value
    };
    format!("{value:.2}")
}

#[cfg(test)]
mod tests {
    use super::{Edge, px};

    #[test]
    fn reaching_an_edge_repeats_until_direction_reverses() {
        let at = |x, previous, edge| Edge::at(px(x), px(previous), px(800.0), edge);
        assert_eq!(at(798.0, 760.0, None), Some(Edge::Right));
        assert_eq!(at(798.0, 798.0, Some(Edge::Right)), Some(Edge::Right));
        assert_eq!(at(797.0, 798.0, Some(Edge::Right)), None);
        assert_eq!(at(2.0, 20.0, None), Some(Edge::Left));
        assert_eq!(at(2.0, 2.0, Some(Edge::Left)), Some(Edge::Left));
        assert_eq!(at(3.0, 2.0, Some(Edge::Left)), None);
        assert_eq!(at(2.0, 2.0, None), None);
    }
}
