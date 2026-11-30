use gpui::{prelude::*, *};
use gpui_component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{Disableable, Selectable, Sizable};

use super::color_input::{ColorEvent, ColorInput};
use super::inspector_font::FontPicker;
use super::number_input;
use super::scrolling::{ScrollThumb, THUMB_TARGET};
use super::theme::{Palette, palette};
use super::{Editor, MONO, button, button_label, icon};
use crate::formats::ass_drawing;
use crate::model::{Cue, Property, Value, parse_time, timecode};

const FORM_WIDTH: f32 = 420.0;
const FORM_PADDING: f32 = 12.0;
const SCROLL_PADDING: f32 = THUMB_TARGET + 4.0;
pub(super) const MAX_WIDTH: f32 = FORM_WIDTH + FORM_PADDING + SCROLL_PADDING + 1.0;
const VALUE_WIDTH: f32 = 92.0;
const KEY_BUTTON_WIDTH: f32 = 20.0;

actions!(inspector, [FocusNextField, FocusPreviousField]);

pub(super) fn init(cx: &mut App) {
    // The multiline input normally binds Tab to indentation.
    let context = Some("SubtitleCaption > Input");
    cx.bind_keys([
        KeyBinding::new("tab", FocusNextField, context),
        KeyBinding::new("shift-tab", FocusPreviousField, context),
    ]);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Field {
    Text,
    Start,
    End,
    Layer,
    Actor,
    Effect,
    Value(Property),
}

impl Field {
    fn number_format(self) -> Option<number_input::NumberFormat> {
        let Self::Value(property) = self else {
            return (self == Self::Layer).then_some(number_input::NumberFormat {
                unit: "",
                scale: 1.0,
                decimals: 0,
                step: 0.25,
                limits: (f64::from(i32::MIN), f64::from(i32::MAX)),
            });
        };
        use Property::*;
        let (unit, scale, step) = if property.is_percent() {
            ("%", 100.0, 0.0025)
        } else {
            match property {
                Size | Outline | OutlineX | OutlineY | ShadowX | ShadowY | Spacing | Blur => {
                    ("px", 1.0, 0.25)
                }
                RotationX | RotationY | RotationZ => ("°", 1.0, 0.25),
                ShearX | ShearY => ("", 1.0, 0.01),
                _ => ("", 1.0, 0.25),
            }
        };
        Some(number_input::NumberFormat {
            unit,
            scale,
            step,
            decimals: 2,
            limits: property.limits(),
        })
    }

    fn number(self, cue: &Cue, time: f64) -> f64 {
        match self {
            Self::Layer => f64::from(cue.layer),
            Self::Value(property) => cue.sample(property, time),
            _ => unreachable!("text field used as a number"),
        }
    }
}

#[derive(Clone, Copy)]
enum Details {
    Appearance,
    Transform,
    Clipping,
    Cue,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InspectorTab {
    Caption,
    Style,
    Layout,
}

impl InspectorTab {
    const ALL: [Self; 3] = [Self::Caption, Self::Style, Self::Layout];

    fn label(self) -> &'static str {
        match self {
            Self::Caption => "Caption",
            Self::Style => "Style",
            Self::Layout => "Layout",
        }
    }
}

pub struct Inspector {
    inputs: Vec<(Field, Entity<InputState>)>,
    numbers: Vec<(Field, number_input::NumberInput)>,
    pub(super) font: FontPicker,
    colors: [Entity<ColorInput>; 4],
    _subscriptions: Vec<Subscription>,
    expanded: [bool; 4],
    tab: InspectorTab,
    scroll: [ScrollHandle; InspectorTab::ALL.len()],
    thumb: ScrollThumb,
    value_drag: Option<number_input::Scrub<(Field, u64)>>,
}

impl Inspector {
    pub(super) fn vector_clip_open(&self) -> bool {
        self.tab == InspectorTab::Layout && self.expanded[Details::Clipping as usize]
    }

    pub(super) fn scrubbing(&self) -> bool {
        self.value_drag.is_some()
    }

    pub(super) fn dragging_color(&self, cx: &App) -> bool {
        self.colors.iter().any(|color| color.read(cx).dragging())
    }

    pub(super) fn close_colors(&self, window: &mut Window, cx: &mut App) {
        for color in &self.colors {
            color.update(cx, |color, cx| color.close(window, cx));
        }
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
        let mut inputs = Vec::new();
        let mut numbers = Vec::new();
        for field in fields {
            let state = if let Some(format) = field.number_format() {
                let input = number_input::NumberInput::new(format, 0.0, window, cx);
                let state = input.state.clone();
                numbers.push((field, input));
                state
            } else {
                let state = cx.new(|cx| {
                    let state = InputState::new(window, cx);
                    if field == Field::Text {
                        state
                            .multi_line(true)
                            .rows(4)
                            .placeholder("Enter subtitle text")
                    } else {
                        state
                    }
                });
                inputs.push((field, state.clone()));
                state
            };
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
                            cue.replace_text(&value);
                            editor.note_change(cx);
                        }
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur if field != Field::Text => {
                        editor.commit_field(field, &state.read(cx).value(), window, cx);
                    }
                    _ => {}
                },
            ));
        }
        let font = FontPicker::new(window, cx);
        let colors = Property::COLORS.map(|property| {
            let input = cx.new(|cx| ColorInput::new(window, cx));
            subscriptions.push(cx.subscribe_in(
                &input,
                window,
                move |editor, _, event, window, cx| match *event {
                    ColorEvent::Opened if editor.clock.is_some() => editor.toggle_play(window, cx),
                    ColorEvent::Opened => {}
                    ColorEvent::Changed(color) => {
                        let [_, r, g, b] = color.to_be_bytes();
                        let time = editor.time;
                        let auto_key = editor.auto_key;
                        if let Some(cue) = editor.cue_mut() {
                            cue.set(
                                property,
                                time,
                                Value::Rgb([r, g, b].map(f64::from)),
                                auto_key,
                            );
                            editor.choose_property(property, cx);
                            editor.note_change(cx);
                        }
                    }
                    ColorEvent::Released => editor.finish_history(),
                },
            ));
            input
        });
        Self {
            inputs,
            numbers,
            font,
            colors,
            _subscriptions: subscriptions,
            expanded: [false; 4],
            tab: InspectorTab::Caption,
            scroll: Default::default(),
            thumb: Default::default(),
            value_drag: None,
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

    fn number(&self, field: Field) -> &number_input::NumberInput {
        &self
            .numbers
            .iter()
            .find(|(key, _)| *key == field)
            .expect("numeric input")
            .1
    }

    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.font.has_focus(window, cx)
            || self
                .colors
                .iter()
                .any(|color| color.read(cx).editing(window, cx))
            || self
                .inputs
                .iter()
                .map(|(_, input)| input)
                .chain(self.numbers.iter().map(|(_, number)| &number.state))
                .any(|state| state.read(cx).focus_handle(cx).is_focused(window))
    }

    pub fn focus_text(&mut self, window: &mut Window, cx: &mut App) {
        self.tab = InspectorTab::Caption;
        self.scroll[self.tab as usize].set_offset(point(px(0.0), px(0.0)));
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
                Field::Actor => cue.layout.actor.clone(),
                Field::Effect => cue.layout.effect.clone(),
                Field::Layer | Field::Value(_) => unreachable!("number field used as text"),
            };
            if input.read(cx).value().as_str() != value {
                input.update(cx, |state, cx| state.set_value(value, window, cx));
            }
        }
        for (field, input) in &self.numbers {
            if force || !input.state.read(cx).focus_handle(cx).is_focused(window) {
                input.sync(field.number(cue, time), window, cx);
            }
        }
        for (state, fields) in self.colors.iter().zip(Property::COLORS) {
            let [r, g, b] = cue.color(fields, time);
            let color = u32::from_be_bytes([0, r, g, b]);
            if state.read(cx).value() != color {
                state.update(cx, |state, cx| state.sync(color, window, cx));
            }
        }
    }

    fn input(&self, field: Field) -> Input {
        Input::new(self.field(field)).tab_index(0)
    }
}

impl Editor {
    fn select_inspector_tab(
        &mut self,
        tab: InspectorTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.inspector.tab != tab {
            if self.inspector.has_focus(window, cx) {
                self.focus.focus(window);
            }
            self.set_font_picker_open(false, window, cx);
            self.inspector.close_colors(window, cx);
            self.inspector.cancel_scroll_drag();
            self.wheel_scroll.cancel();
            self.inspector.tab = tab;
            cx.notify();
        }
    }

    fn begin_property_scrub(
        &mut self,
        field: Field,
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
        self.inspector.value_drag = Some(self.inspector.number(field).begin(
            (field, cue.id),
            field.number(cue, self.time),
            &self.focus,
            event,
            window,
            cx,
        ));
        if let Field::Value(property) = field {
            self.choose_property(property, cx);
        }
        cx.notify();
    }

    pub(super) fn property_drag(&mut self) -> Option<&mut number_input::Scrub<(Field, u64)>> {
        self.inspector.value_drag.as_mut()
    }

    pub(super) fn apply_property_scrub(
        &mut self,
        delta: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(drag) = self.inspector.value_drag.as_mut() else {
            return false;
        };
        if self.selected != Some(drag.target.1) {
            return false;
        }
        let Some(((field, _), value)) = drag.advance(delta) else {
            return false;
        };
        match field {
            Field::Value(property) => self.set_value(property, value, cx),
            Field::Layer => self.set_layer(value.round() as i32, cx),
            _ => unreachable!("text field used as a number"),
        }
        if let Some(cue) = self.cue() {
            self.inspector
                .number(field)
                .sync(field.number(cue, self.time), window, cx);
            if field == Field::Value(Property::Width) {
                self.inspector.number(Field::Value(Property::X)).sync(
                    cue.sample(Property::X, self.time),
                    window,
                    cx,
                );
            }
        }
        true
    }

    fn set_layer(&mut self, layer: i32, cx: &mut Context<Self>) {
        if let Some(cue) = self.cue_mut()
            && cue.layer != layer
        {
            cue.layer = layer;
            self.note_change(cx);
        }
    }

    fn numeric_field(
        &self,
        field: Field,
        id: impl Into<ElementId>,
        cx: &mut Context<Self>,
    ) -> Input {
        self.inspector.number(field).view(
            id,
            cx.listener(move |editor, event, window, cx| {
                editor.begin_property_scrub(field, event, window, cx);
            }),
            cx,
        )
    }

    pub(super) fn finish_property_scrub(&mut self, cx: &mut Context<Self>) {
        if self.inspector.value_drag.take().is_some() {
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
            Field::Layer | Field::Value(_) => {
                let format = self.inspector.number(field).format;
                if let Some(value) = format.parse(value) {
                    match field {
                        Field::Layer if value == format.clamp(value) => {
                            self.set_layer(value as i32, cx)
                        }
                        Field::Layer => {
                            self.report("Enter a whole number in the layer range", cx);
                            return;
                        }
                        Field::Value(property) => {
                            let value = format.clamp(value);
                            if self.cue().is_some_and(|cue| {
                                (field.number(cue, self.time) - value).abs()
                                    >= format.half_display_unit()
                            }) {
                                self.choose_property(property, cx);
                                self.set_value(property, value, cx);
                            }
                        }
                        _ => unreachable!(),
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
        let tab = self.inspector.tab;
        let scroll = &self.inspector.scroll[tab as usize];
        let header = div()
            .flex()
            .flex_col()
            .flex_none()
            .pl(px(FORM_PADDING))
            .pr(px(SCROLL_PADDING))
            .border_b_1()
            .border_color(rgb(p.line))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .h(px(39.0))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(14.0))
                            .child("Properties"),
                    )
                    .when_some(selected, |header, cue| {
                        header.child(
                            div()
                                .text_color(rgb(p.muted))
                                .font_family(MONO)
                                .text_size(px(11.0))
                                .child(format!("Cue {}", cue.id)),
                        )
                    }),
            )
            .when(selected.is_some(), |header| {
                header.child(
                    div()
                        .id("inspector-tabs")
                        .flex()
                        .gap(px(4.0))
                        .pb(px(8.0))
                        .children(InspectorTab::ALL.map(|target| {
                            button(
                                target.label(),
                                target.label(),
                                tab == target,
                                cx.listener(move |this, _, window, cx| {
                                    this.select_inspector_tab(target, window, cx);
                                }),
                                cx,
                            )
                            .flex_1()
                            .h(px(28.0))
                        })),
                )
            });
        let content = if let Some(cue) = selected {
            let fields = match tab {
                InspectorTab::Caption => self.caption_controls(cue, cx),
                InspectorTab::Style => form()
                    .child(self.typography_controls(cue, cx))
                    .child(self.appearance_controls(cue, cx)),
                InspectorTab::Layout => form()
                    .child(self.placement_controls(cue, cx))
                    .child(self.clipping_controls(cue, cx)),
            };
            div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(
                    self.wheel_scroll
                        .scrollable(scroll.clone(), cx.entity_id(), |_| {}),
                )
                .child(
                    div()
                        .id(("properties", tab as usize))
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(scroll)
                        .p(px(FORM_PADDING))
                        .pr(px(SCROLL_PADDING))
                        .child(fields),
                )
                .child(
                    self.inspector
                        .thumb
                        .vertical(scroll.clone(), cx.entity_id(), |_| {}),
                )
                .into_any_element()
        } else {
            div()
                .p(px(FORM_PADDING))
                .text_size(px(13.0))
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
            .child(content)
    }

    fn caption_controls(&self, cue: &Cue, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let title = if ass_drawing::is_drawing(cue) {
            "Drawing commands"
        } else {
            "Subtitle text"
        };
        form()
            .child(
                section(title, p).child(
                    div()
                        .key_context("SubtitleCaption")
                        .on_action(|_: &FocusNextField, window, _| window.focus_next())
                        .on_action(|_: &FocusPreviousField, window, _| window.focus_prev())
                        .child(self.inspector.input(Field::Text).h(px(100.0))),
                ),
            )
            .child(
                section("Timing", p).child(
                    div()
                        .flex()
                        .gap(px(8.0))
                        .child(labeled_input(
                            "Start",
                            self.inspector.input(Field::Start).font_family(MONO),
                            p,
                        ))
                        .child(labeled_input(
                            "End",
                            self.inspector.input(Field::End).font_family(MONO),
                            p,
                        )),
                ),
            )
            .child(
                section_break(p).child(self.details(Details::Cue, "Cue details", cx, |cx| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(labeled_input(
                            "Layer",
                            self.numeric_field(Field::Layer, "scrub-layer", cx),
                            p,
                        ))
                        .child(labeled_input(
                            "Speaker",
                            self.inspector.input(Field::Actor),
                            p,
                        ))
                        .child(labeled_input(
                            "ASS effect",
                            self.inspector.input(Field::Effect),
                            p,
                        ))
                })),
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

    fn typography_controls(&self, cue: &Cue, cx: &mut Context<Self>) -> Div {
        use Property::{Size, Spacing};

        let p = palette(cx);
        let emphasis =
            |glyph, label, active, field: fn(&mut Cue) -> &mut bool, cx: &mut Context<Self>| {
                choice_button(glyph, label, active, cx).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(cue) = this.cue_mut() {
                            let value = field(cue);
                            *value = !*value;
                            this.note_change(cx);
                        }
                    },
                ))
            };
        section("Typography", p)
            .child(self.inspector.font.view(&cue.font, cx))
            .child(div().flex().items_center().gap(px(4.0)).children([
                emphasis("bold", "Bold", cue.bold, |cue| &mut cue.bold, cx),
                emphasis("italic", "Italic", cue.italic, |cue| &mut cue.italic, cx),
                emphasis(
                    "underline",
                    "Underline",
                    cue.underline,
                    |cue| &mut cue.underline,
                    cx,
                ),
                emphasis(
                    "strikethrough",
                    "Strikethrough",
                    cue.strike,
                    |cue| &mut cue.strike,
                    cx,
                ),
            ]))
            .child(self.properties(cue, &[Size, Spacing], cx))
    }

    fn appearance_controls(&self, cue: &Cue, cx: &mut Context<Self>) -> Div {
        use Property::*;

        let p = palette(cx);
        section("Appearance", p)
            .border_t_1()
            .border_color(rgb(p.line))
            .pt(px(12.0))
            .child(self.properties(cue, &[FillColor, StrokeColor, Outline, Opacity], cx))
            .child(
                self.details(Details::Appearance, "Fill, stroke & shadow", cx, |cx| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(self.properties(
                            cue,
                            &[FillOpacity, SecondaryColor, SecondaryOpacity],
                            cx,
                        ))
                        .child(
                            labeled_group("Stroke", p)
                                .child(self.properties(
                                    cue,
                                    &[StrokeOpacity, OutlineX, OutlineY],
                                    cx,
                                ))
                                .child(div().flex().child(button(
                                    "border-style",
                                    if cue.layout.border_style == 3 {
                                        "Border: Box"
                                    } else {
                                        "Border: Outline"
                                    },
                                    false,
                                    cx.listener(|this, _, _, cx| {
                                        if let Some(cue) = this.cue_mut() {
                                            cue.layout.border_style =
                                                if cue.layout.border_style == 3 { 1 } else { 3 };
                                            this.note_change(cx);
                                        }
                                    }),
                                    cx,
                                ))),
                        )
                        .child(labeled_group("Shadow and blur", p).child(self.properties(
                            cue,
                            &[ShadowColor, ShadowOpacity, ShadowX, ShadowY, Blur, EdgeBlur],
                            cx,
                        )))
                }),
            )
    }

    fn placement_controls(&self, cue: &Cue, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let alignment = cue.layout.alignment.clamp(1, 9) - 1;
        let horizontal = (alignment / 3) * 3;
        let vertical = alignment % 3;
        section("Placement", p)
            .child(self.properties(cue, &[Property::X, Property::Y, Property::Width], cx))
            .child(
                choice_row("Horizontal alignment", p).child(self.alignment_buttons(
                    alignment,
                    [
                        ("align-left", "Align text left", horizontal),
                        ("align-center", "Center text", horizontal + 1),
                        ("align-right", "Align text right", horizontal + 2),
                    ],
                    cx,
                )),
            )
            .child(
                choice_row("Vertical anchor", p).child(self.alignment_buttons(
                    alignment,
                    [
                        ("layout-align-top", "Anchor at top", vertical + 6),
                        ("layout-align-middle", "Anchor at middle", vertical + 3),
                        ("layout-align-bottom", "Anchor at bottom", vertical),
                    ],
                    cx,
                )),
            )
            .child(
                div().flex().gap(px(8.0)).pt(px(4.0)).children(
                    [
                        ("center-in-frame", "Center in frame", false),
                        ("reset-placement", "Reset placement", true),
                    ]
                    .map(|(id, label, reset)| {
                        button(
                            id,
                            label,
                            false,
                            cx.listener(move |this, _, window, cx| {
                                this.change_placement(reset, window, cx);
                            }),
                            cx,
                        )
                        .flex_1()
                        .px(px(5.0))
                        .border_1()
                        .border_color(rgb(p.line))
                    }),
                ),
            )
            .child(
                self.details(Details::Transform, "Transform & wrapping", cx, |cx| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(self.properties(cue, &Property::TRANSFORM[3..], cx))
                        .child(div().flex().child(button(
                            "wrap",
                            format!(
                                "Wrap: {}",
                                ["Smart top", "Word", "Manual", "Smart bottom"]
                                    [usize::from(cue.layout.wrap.min(3))]
                            ),
                            false,
                            cx.listener(|this, _, _, cx| {
                                if let Some(cue) = this.cue_mut() {
                                    cue.layout.wrap = (cue.layout.wrap + 1) % 4;
                                    this.note_change(cx);
                                }
                            }),
                            cx,
                        )))
                }),
            )
    }

    fn clipping_controls(&self, cue: &Cue, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let vector = ass_drawing::clip_inverse(cue);
        section_break(p).child(self.details(Details::Clipping, "Clipping", cx, |cx| {
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(if vector.is_some() {
                    field_label("Drag clip points in the preview.", p)
                } else {
                    self.properties(cue, Property::CLIP, cx)
                })
                .child(
                    div()
                        .flex()
                        .gap(px(6.0))
                        .child(button(
                            "invert-clip",
                            "Invert clip",
                            vector.unwrap_or(cue.layout.inverse_clip),
                            cx.listener(|this, _, _, cx| {
                                if let Some(cue) = this.cue_mut() {
                                    if let Some(inverse) = ass_drawing::clip_inverse(cue) {
                                        ass_drawing::change_clip(cue, Some(!inverse));
                                    } else {
                                        cue.layout.inverse_clip = !cue.layout.inverse_clip;
                                    }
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
                                    ass_drawing::change_clip(cue, None);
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
        }))
    }

    fn alignment_buttons(
        &self,
        alignment: u8,
        choices: [(&'static str, &'static str, u8); 3],
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .gap(px(4.0))
            .children(choices.map(|(glyph, label, value)| {
                choice_button(glyph, label, alignment == value, cx).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(cue) = this.cue_mut() {
                            cue.layout.alignment = value + 1;
                            this.note_change(cx);
                        }
                    },
                ))
            }))
    }

    fn details(
        &self,
        group: Details,
        label: &'static str,
        cx: &mut Context<Self>,
        content: impl FnOnce(&mut Context<Self>) -> Div,
    ) -> Div {
        let p = palette(cx);
        let index = group as usize;
        let expanded = self.inspector.expanded[index];
        div()
            .child(
                Button::new(("property-details", index))
                    .small()
                    .ghost()
                    .h(px(28.0))
                    .w_full()
                    .justify_start()
                    .px(px(4.0))
                    .icon(
                        icon(if expanded {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        })
                        .text_color(rgb(p.muted)),
                    )
                    .child(button_label(label, p.text))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.inspector.expanded[index] = !this.inspector.expanded[index];
                        cx.notify();
                    })),
            )
            .when(expanded, |section| {
                section.child(div().pt(px(8.0)).child(content(cx)))
            })
    }

    fn properties(&self, cue: &Cue, properties: &[Property], cx: &mut Context<Self>) -> Div {
        div().children(
            properties
                .iter()
                .map(|&property| self.property_row(cue, property, cx)),
        )
    }

    fn property_row(&self, cue: &Cue, property: Property, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = palette(cx);
        let active = self.property == property;
        let playing = !self.show_playhead_keys();
        let key_here = !playing && self.key_at_frame(property, self.time).is_some();
        let toggle_enabled = playing || key_here || (cue.start..=cue.end).contains(&self.time);
        let key_button = |action, glyph, label, enabled: bool| {
            Button::new((action, property as usize))
                .small()
                .ghost()
                .w(px(KEY_BUTTON_WIDTH))
                .px(px(0.0))
                .icon(if playing {
                    icon(glyph).text_color(rgb(p.muted))
                } else {
                    icon(glyph)
                })
                .disabled(!enabled)
                .tooltip(label)
        };
        let input = if let Some(index) = Property::COLORS.iter().position(|&p| p == property) {
            self.inspector.colors[index].clone().into_any_element()
        } else {
            self.numeric_field(
                Field::Value(property),
                ("scrub-value", property as usize),
                cx,
            )
            .w_full()
            .into_any_element()
        };
        div()
            .id(("property-row", property as usize))
            .flex()
            .items_center()
            .min_h(px(32.0))
            .gap(px(8.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .line_height(px(14.0))
                    .text_size(px(12.0))
                    .text_color(rgb(if active { p.accent_text() } else { p.text }))
                    .child(property.label()),
            )
            .child(div().w(px(VALUE_WIDTH)).flex_none().child(input))
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_none()
                    .w(px(KEY_BUTTON_WIDTH * 4.0))
                    .child(
                        key_button(
                            "previous-key",
                            "player-track-prev",
                            "Previous keyframe",
                            playing || self.adjacent_key_target(property, false).is_some(),
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                if this.adjacent_key_target(property, false).is_none() {
                                    return;
                                }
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
                            if playing {
                                "Add or remove keyframe at playhead"
                            } else if key_here {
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
                            playing || self.adjacent_key_target(property, true).is_some(),
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                if this.adjacent_key_target(property, true).is_none() {
                                    return;
                                }
                                this.focus.focus(window);
                                if this.property != property {
                                    this.choose_property(property, cx);
                                }
                                this.adjacent_key(true, window, cx);
                            },
                        )),
                    )
                    .when(!matches!(property, Property::X | Property::Y), |actions| {
                        actions.child(
                            Button::new(("show-curve", property as usize))
                                .small()
                                .ghost()
                                .w(px(KEY_BUTTON_WIDTH))
                                .px(px(0.0))
                                .when(active, |button| button.selected(true))
                                .icon(icon("chart-line").text_color(rgb(if active {
                                    p.accent_text()
                                } else {
                                    p.muted
                                })))
                                .tooltip(format!("Show {} curve", property.label().to_lowercase()))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.focus.focus(window);
                                    this.choose_property(property, cx);
                                })),
                        )
                    }),
            )
    }
}

fn labeled_group(label: &'static str, p: Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(field_label(label, p))
}

fn choice_row(label: &'static str, p: Palette) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(field_label(label, p))
}

fn choice_button(glyph: &'static str, label: &'static str, active: bool, cx: &App) -> Button {
    let p = palette(cx);
    let foreground = if active { p.accent_text() } else { p.text };
    let background = if active { p.selected() } else { p.base };
    let border = if active { p.accent } else { p.line };
    Button::new(glyph)
        .small()
        .size(px(27.0))
        .custom(
            ButtonCustomVariant::new(cx)
                .color(rgb(background).into())
                .foreground(rgb(foreground).into())
                .border(rgb(border).into())
                .hover(rgb(if active { p.selected_hover() } else { p.field }).into())
                .active(rgb(p.selected_hover()).into()),
        )
        .icon(icon(glyph).text_color(rgb(foreground)))
        .tooltip(label)
}

fn form() -> Div {
    div()
        .w_full()
        .max_w(px(FORM_WIDTH))
        .mx_auto()
        .flex()
        .flex_col()
        .gap(px(16.0))
}

fn section_break(p: Palette) -> Div {
    div().border_t_1().border_color(rgb(p.line)).pt(px(8.0))
}

fn section(title: &'static str, p: Palette) -> Div {
    div().flex().flex_col().gap(px(8.0)).child(
        div()
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(13.0))
            .text_color(rgb(p.text))
            .child(title),
    )
}

fn field_label(title: &'static str, p: Palette) -> Div {
    div()
        .text_size(px(12.0))
        .text_color(rgb(p.muted))
        .child(title)
}

fn labeled_input(title: &'static str, input: Input, p: Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap(px(4.0))
        .child(field_label(title, p))
        .child(input.small().h(px(28.0)))
}
