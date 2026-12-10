use std::ops::Range;

use gpui::{prelude::*, *};
use gpui_component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState, SelectAll};
use gpui_component::{Disableable, Selectable, Sizable};

use super::color_input::{ColorEvent, ColorInput};
use super::formatting::Section as FormatSection;
use super::inspector_font::FontPicker;
use super::number_input;
use super::scrolling::{ScrollThumb, THUMB_TARGET};
use super::selector::{Choice, Selector, SelectorTrigger};
use super::theme::{Palette, palette};
use super::{Editor, IconLabel, MONO, button, button_base, button_label, icon, icon_button};
use crate::formats::ass::{
    drawing as ass_drawing,
    inline::{self as ass_inline, Emphasis},
};
use crate::model::{Cue, Property, Value, formatting::Change, parse_time, timecode};

const FORM_WIDTH: f32 = 420.0;
const FORM_PADDING: f32 = 12.0;
const SCROLL_PADDING: f32 = THUMB_TARGET + 4.0;
pub(super) const MAX_WIDTH: f32 = FORM_WIDTH + FORM_PADDING + SCROLL_PADDING + 1.0;
const VALUE_WIDTH: f32 = 92.0;
const KEY_BUTTON_WIDTH: f32 = 20.0;
const TOOLBAR_CONTROL_HEIGHT: Pixels = px(26.0);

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
    ShapeWidth,
    ShapeHeight,
    ShapeBaseline,
    Value(Property),
    ToolbarSize,
}

impl Field {
    fn model_field(self) -> Self {
        match self {
            Self::ToolbarSize => Self::Value(Property::Size),
            field => field,
        }
    }

    fn shape_axis(self) -> usize {
        usize::from(self == Self::ShapeHeight)
    }

    fn number_format(self) -> Option<number_input::NumberFormat> {
        if matches!(
            self,
            Self::ShapeWidth | Self::ShapeHeight | Self::ShapeBaseline
        ) {
            return Some(number_input::NumberFormat {
                unit: "px",
                scale: 1.0,
                decimals: 2,
                step: 0.25,
                limits: if self == Self::ShapeBaseline {
                    (-100_000.0, 100_000.0)
                } else {
                    (0.01, 100_000.0)
                },
            });
        }
        let Self::Value(property) = self.model_field() else {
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
            Self::ShapeWidth | Self::ShapeHeight => cue.shape.as_ref().map_or(0.0, |shape| {
                shape.dimension(self.shape_axis(), cue.local(time))
            }),
            Self::ShapeBaseline => cue.shape.as_ref().map_or(0.0, |shape| shape.baseline),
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
    Effects,
}

impl InspectorTab {
    const ALL: [Self; 4] = [Self::Caption, Self::Style, Self::Layout, Self::Effects];

    fn label(self, vector: bool) -> &'static str {
        match self {
            Self::Caption if vector => "Shape",
            Self::Style if vector => "Paint",
            Self::Caption => "Caption",
            Self::Style => "Style",
            Self::Layout => "Layout",
            Self::Effects => "Effects",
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
    text_selection: Option<(u64, Range<usize>)>,
    scroll: [ScrollHandle; InspectorTab::ALL.len()],
    thumb: ScrollThumb,
    value_drag: Option<number_input::Scrub<(Field, u64)>>,
}

impl Inspector {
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
            Field::ShapeWidth,
            Field::ShapeHeight,
            Field::ShapeBaseline,
            Field::ToolbarSize,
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
                    InputEvent::Focus if field == Field::Text => {
                        editor.finish_inline(false, window, cx);
                    }
                    InputEvent::Blur if field == Field::Text => {
                        editor.finish_history();
                    }
                    InputEvent::Blur if field == Field::ToolbarSize => {
                        editor.commit_field(field, &state.read(cx).value(), window, cx);
                        state.update(cx, |state, cx| state.unselect(window, cx));
                    }
                    InputEvent::Change if field == Field::Text => {
                        let value = state.read(cx).value();
                        if let Some((index, cue)) = editor
                            .document
                            .project
                            .cues
                            .iter_mut()
                            .enumerate()
                            .find(|(_, cue)| editor.selected == Some(cue.id))
                            && !ass_drawing::is_drawing(cue)
                            && cue.text != value.as_str()
                        {
                            cue.replace_text(&value);
                            editor.note_caption_edit(index, cx);
                        }
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur if field != Field::Text => {
                        editor.commit_field(field, &state.read(cx).value(), window, cx);
                    }
                    _ => {}
                },
            ));
            if field == Field::Text {
                subscriptions.push(cx.observe_in(&state, window, |editor, input, window, cx| {
                    if input.read(cx).focus_handle(cx).is_focused(window)
                        && editor.inline_edit.is_none()
                        && let Some(range) = super::text_input::selection(&input, window, cx)
                    {
                        editor.set_text_selection(range, window, cx);
                    }
                }));
            }
        }
        let font = FontPicker::new(window, cx);
        let colors = Property::COLORS.map(|property| {
            let input = cx.new(|cx| ColorInput::new(window, cx));
            subscriptions.push(cx.subscribe_in(
                &input,
                window,
                move |editor, _, event, window, cx| match *event {
                    ColorEvent::Opened if editor.playback.clock.is_some() => {
                        editor.toggle_play(window, cx)
                    }
                    ColorEvent::Opened => {}
                    ColorEvent::SampleRequested => {
                        if editor.playback.picture.is_some() && editor.cue().is_some() {
                            editor.color_sample =
                                Some(super::formatting::ColorSample::Property(property));
                            editor.inspector.close_colors(window, cx);
                            editor.focus.focus(window);
                            cx.notify();
                        } else {
                            editor.status("Open a video to sample a color", cx);
                        }
                    }
                    ColorEvent::Changed(color) => {
                        let [_, r, g, b] = color.to_be_bytes();
                        let time = editor.property_edit_time(property);
                        let auto_key = editor.auto_key;
                        if editor.cue().is_some() {
                            let value = Value::Rgb([r, g, b].map(f64::from));
                            if !editor.set_selection_value(property, value, cx) {
                                if let Some(cue) = editor.cue_mut() {
                                    cue.set(property, time, value, auto_key);
                                }
                                editor.choose_property(property, cx);
                                editor.note_change(cx);
                            }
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
            text_selection: None,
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
        super::value_field::has_focus(window, cx)
            || self.font.has_focus(window, cx)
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

    pub(super) fn show_shape(&mut self, window: &mut Window, cx: &mut App) {
        self.close_colors(window, cx);
        self.clear_selection();
        self.tab = InspectorTab::Caption;
        self.scroll[self.tab as usize].set_offset(point(px(0.0), px(0.0)));
    }

    pub(super) fn use_color_sample(
        &self,
        property: Property,
        color: u32,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(index) = Property::COLORS
            .iter()
            .position(|&channel| channel == property)
        {
            self.colors[index].update(cx, |input, cx| input.choose_sample(color, window, cx));
        }
    }

    pub fn focus_text(&mut self, window: &mut Window, cx: &mut App) {
        self.show_shape(window, cx);
        self.field(Field::Text)
            .update(cx, |input, cx| input.focus(window, cx));
    }

    pub(super) fn font_family<'a>(&self, cue: &'a Cue) -> &'a str {
        self.selected_text(cue)
            .map_or(cue.font.as_str(), |selection| {
                ass_inline::font_at(cue, selection.start)
            })
    }

    fn value_at(&self, cue: &Cue, property: Property, time: f64) -> Value {
        self.selected_text(cue)
            .filter(|_| ass_inline::supports(property))
            .map_or_else(
                || cue.value(property, time),
                |selection| ass_inline::value_at(cue, selection.start, property, time),
            )
    }

    fn number_at(&self, field: Field, cue: &Cue, time: f64) -> f64 {
        match field.model_field() {
            Field::Value(property) => self.value_at(cue, property, time).scalar(),
            _ => field.number(cue, time),
        }
    }

    pub(super) fn selected_text(&self, cue: &Cue) -> Option<&Range<usize>> {
        let (id, range) = self.text_selection.as_ref()?;
        (*id == cue.id && cue.text.get(range.clone()).is_some()).then_some(range)
    }

    pub(super) fn clear_selection(&mut self) {
        self.text_selection = None;
    }

    pub(super) fn subtitle_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.field(Field::Text)
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
    }

    pub(super) fn subtitle_caret(&self, cue: &Cue, window: &Window, cx: &App) -> Option<usize> {
        let field = self.field(Field::Text).read(cx);
        (self.subtitle_input_focused(window, cx) && field.text().len() == cue.text.len())
            .then(|| field.cursor())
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
                && (*field == Field::Text || input.read(cx).focus_handle(cx).is_focused(window))
            {
                continue;
            }
            let value = match *field {
                Field::Text => cue.text.clone(),
                Field::Start => timecode(cue.start, '.', 3),
                Field::End => timecode(cue.end, '.', 3),
                _ => unreachable!("number field used as text"),
            };
            if input.read(cx).value().as_str() != value {
                input.update(cx, |state, cx| state.set_value(value, window, cx));
            }
        }
        for (field, input) in &self.numbers {
            if force || !input.state.read(cx).focus_handle(cx).is_focused(window) {
                input.sync(self.number_at(*field, cue, time), window, cx);
            }
        }
        for (state, fields) in self.colors.iter().zip(Property::COLORS) {
            let [r, g, b] = self.value_at(cue, fields, time).rgb();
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
    fn set_text_selection(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selection = self
            .cue()
            .filter(|cue| !range.is_empty() && cue.text.get(range.clone()).is_some())
            .map(|cue| (cue.id, range));
        if self.inspector.text_selection != selection {
            self.inspector.text_selection = selection;
            self.inspector
                .sync(self.cue(), self.playback.time, false, window, cx);
            cx.notify();
        }
    }

    pub(super) fn select_canvas_text(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .inline_edit
            .as_ref()
            .is_some_and(|edit| self.selected == Some(edit.id))
        {
            if !range.is_empty() && self.inspector.tab != InspectorTab::Style {
                self.select_inspector_tab(InspectorTab::Style, window, cx);
                self.inspector.scroll[InspectorTab::Style as usize]
                    .set_offset(point(px(0.0), px(0.0)));
            }
            self.set_text_selection(range, window, cx);
        }
    }

    pub(super) fn deselect_subtitle_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_inline(false, window, cx);
        let input = self.inspector.field(Field::Text).clone();
        input.update(cx, |input, cx| input.unselect(window, cx));
        self.set_text_selection(0..0, window, cx);
    }

    pub(super) fn has_selected_text(&self) -> bool {
        self.cue()
            .is_some_and(|cue| self.inspector.selected_text(cue).is_some())
    }

    pub(super) fn toggle_selected_emphasis(&mut self, style: Emphasis, cx: &mut Context<Self>) {
        if let Some(range) = self
            .cue()
            .and_then(|cue| self.inspector.selected_text(cue))
            .cloned()
            && let Some(cue) = self.cue_mut()
        {
            style.toggle(cue, range);
            self.note_change(cx);
        }
    }

    fn set_font_weight(&mut self, id: u64, weight: u16, cx: &mut Context<Self>) {
        let selection = self
            .cue()
            .and_then(|cue| self.inspector.selected_text(cue))
            .cloned();
        if let Some(cue) = self.cue_mut().filter(|cue| cue.id == id) {
            let range = selection.unwrap_or(0..cue.text.len());
            if range.is_empty() {
                return;
            }
            ass_inline::set_font_weight(cue, range, weight);
            self.note_change(cx);
        }
    }

    fn set_selection_value(
        &mut self,
        property: Property,
        value: Value,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(selection) = self
            .cue()
            .and_then(|cue| self.inspector.selected_text(cue))
            .cloned()
        else {
            return false;
        };
        let time = self.playback.time;
        if let Some(cue) = self.cue_mut()
            && ass_inline::set_value(cue, selection, property, value, time)
        {
            self.note_change(cx);
            true
        } else {
            false
        }
    }

    fn set_inspector_value(&mut self, property: Property, value: f64, cx: &mut Context<Self>) {
        if !self.set_selection_value(property, Value::Scalar(value), cx) {
            self.choose_property(property, cx);
            self.set_value(property, value, cx);
        }
    }

    pub(super) fn set_inspector_font(&mut self, family: &str, cx: &mut Context<Self>) {
        let selection = self
            .cue()
            .and_then(|cue| self.inspector.selected_text(cue))
            .cloned();
        let Some(cue) = self.cue_mut() else {
            return;
        };
        if let Some(selection) = selection {
            ass_inline::set_font(cue, selection, family);
        } else if cue.font != family {
            cue.font = family.to_owned();
        } else {
            return;
        }
        self.note_change(cx);
    }

    fn select_inspector_tab(
        &mut self,
        tab: InspectorTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.inspector.tab != tab {
            self.color_sample = None;
            if matches!(tab, InspectorTab::Effects | InspectorTab::Layout) {
                self.remember_formatting_position(window, cx);
                self.deselect_subtitle_text(window, cx);
            }
            if self.inspector.has_focus(window, cx)
                && !self.inspector.subtitle_input_focused(window, cx)
            {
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
        if self.playback.clock.is_some() {
            self.toggle_play(window, cx);
        }
        let cue = self.cue().unwrap();
        self.inspector.value_drag = Some(self.inspector.number(field).begin(
            (field, cue.id),
            self.inspector.number_at(field, cue, self.playback.time),
            &self.focus,
            event,
            window,
            cx,
        ));
        if !self
            .cue()
            .is_some_and(|cue| self.inspector.selected_text(cue).is_some())
            && let Field::Value(property) = field.model_field()
        {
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
        match field.model_field() {
            Field::Value(property) => self.set_inspector_value(property, value, cx),
            Field::Layer => self.set_layer(value.round() as i32, cx),
            Field::ShapeWidth | Field::ShapeHeight | Field::ShapeBaseline => {
                self.set_shape_value(field, value, cx)
            }
            _ => unreachable!("text field used as a number"),
        }
        if let Some(cue) = self.cue() {
            self.inspector.number(field).sync(
                self.inspector.number_at(field, cue, self.playback.time),
                window,
                cx,
            );
            let linked = match field {
                Field::Value(Property::Width) => Some(Field::Value(Property::X)),
                Field::Value(Property::Size) => Some(Field::ToolbarSize),
                Field::ToolbarSize => Some(Field::Value(Property::Size)),
                _ => None,
            };
            if let Some(linked) = linked {
                self.inspector.number(linked).sync(
                    self.inspector.number_at(linked, cue, self.playback.time),
                    window,
                    cx,
                );
            }
        }
        true
    }

    fn set_layer(&mut self, layer: i32, cx: &mut Context<Self>) {
        if let Some(cue) = self.cue() {
            self.place_selected_cue(layer, cue.start, cue.end, cx);
        }
    }

    fn set_shape_value(&mut self, field: Field, value: f64, cx: &mut Context<Self>) {
        let time = self.path_edit_time();
        let auto_key = self.auto_key;
        let Some(cue) = self.cue_mut() else { return };
        let local = cue.local(time);
        let Some(shape) = cue.shape.as_mut() else {
            return;
        };
        let changed = if field == Field::ShapeBaseline {
            let changed = shape.baseline != value;
            shape.baseline = value;
            changed
        } else {
            shape.resize(field.shape_axis(), value, local, auto_key)
        };
        if changed {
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
        let reject = match field.model_field() {
            Field::Start | Field::End => {
                let time = parse_time(value);
                if let Some(cue) = self.cue() {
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
                        let (start, end) = if field == Field::Start {
                            (time, cue.end)
                        } else {
                            (cue.start, time)
                        };
                        self.place_selected_cue(cue.layer, start, end, cx);
                        false
                    } else {
                        true
                    }
                } else {
                    false
                }
            }

            Field::Layer
            | Field::Value(_)
            | Field::ShapeWidth
            | Field::ShapeHeight
            | Field::ShapeBaseline => {
                let format = self.inspector.number(field).format;
                if let Some(value) = format.parse(value) {
                    match field.model_field() {
                        Field::Layer if value == format.clamp(value) => {
                            self.set_layer(value as i32, cx)
                        }
                        Field::Layer => {
                            self.report("Enter a whole number in the layer range", cx);
                            return;
                        }
                        Field::ShapeWidth | Field::ShapeHeight | Field::ShapeBaseline => {
                            let value = format.clamp(value);
                            if self.cue().is_some_and(|cue| {
                                (field.number(cue, self.playback.time) - value).abs()
                                    >= format.half_display_unit()
                            }) {
                                self.set_shape_value(field, value, cx);
                            }
                        }
                        Field::Value(property) => {
                            let value = format.clamp(value);
                            if self.cue().is_some_and(|cue| {
                                (self.inspector.number_at(field, cue, self.playback.time) - value)
                                    .abs()
                                    >= format.half_display_unit()
                            }) {
                                self.set_inspector_value(property, value, cx);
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
            Field::ToolbarSize => unreachable!(),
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
                .sync(self.cue(), self.playback.time, false, window, cx);
        }
    }

    pub(super) fn inspector_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let project_settings = self.subtitle_settings_open;
        let selected = if project_settings { None } else { self.cue() };
        let vector = selected.is_some_and(ass_drawing::is_drawing);
        let tab = self.inspector.tab;
        let scroll = if project_settings {
            &self.subtitle_settings_scroll
        } else {
            &self.inspector.scroll[tab as usize]
        };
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
                            .child(if project_settings {
                                "Subtitle settings"
                            } else {
                                "Properties"
                            }),
                    )
                    .when(project_settings, |header| {
                        header.child(button(
                            "close-subtitle-settings",
                            "Done",
                            false,
                            cx.listener(|editor, _, window, cx| {
                                editor.close_subtitle_settings(window, cx)
                            }),
                            cx,
                        ))
                    })
                    .when_some(selected, |header, cue| {
                        header.child(
                            div()
                                .flex()
                                .gap(px(6.0))
                                .items_center()
                                .child(
                                    div()
                                        .text_color(rgb(p.muted))
                                        .font_family(MONO)
                                        .text_size(px(11.0))
                                        .child(format!("Cue {}", cue.id)),
                                )
                                .child(icon_button(
                                    "record",
                                    "circle-dot",
                                    IconLabel::Hint("Auto-key"),
                                    self.auto_key,
                                    cx.listener(|editor, _, _, cx| {
                                        editor.auto_key = !editor.auto_key;
                                        cx.notify();
                                    }),
                                    cx,
                                )),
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
                                target.label(false),
                                target.label(vector),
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
        let fields = if project_settings {
            Some(form().child(self.subtitle_settings_panel(cx)))
        } else {
            selected.map(|cue| match tab {
                InspectorTab::Caption => self.caption_controls(cue, cx),
                InspectorTab::Style => form()
                    .when(!vector, |form| {
                        form.child(self.style_text_input(cue, cx)).child(
                            section("Typography", p).child(self.properties(
                                cue,
                                if self.has_selected_text() {
                                    &[Property::Spacing]
                                } else {
                                    Property::TYPE
                                },
                                cx,
                            )),
                        )
                    })
                    .child(self.appearance_controls(cue, cx)),
                InspectorTab::Layout => form()
                    .child(self.placement_controls(cue, cx))
                    .child(self.margin_controls(cue, cx))
                    .child(self.clipping_controls(cue, cx))
                    .children(self.formatting_section(cue, FormatSection::Layout, cx)),
                InspectorTab::Effects => form()
                    .child(self.quick_fade(cue, cx))
                    .children(self.karaoke_controls(cue, cx))
                    .child(self.motion_controls(cue, cx))
                    .children(self.formatting_section(cue, FormatSection::Animation, cx)),
            })
        };
        let content = if let Some(fields) = fields {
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
                        .id((
                            "properties",
                            if project_settings {
                                InspectorTab::ALL.len()
                            } else {
                                tab as usize
                            },
                        ))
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
        } else if let Some(layer) = self.selected_layer {
            self.layer_controls(layer, cx).into_any_element()
        } else {
            div()
                .p(px(FORM_PADDING))
                .text_size(px(13.0))
                .text_color(rgb(p.muted))
                .child("Select a clip or layer to edit its properties.")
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

    fn layer_controls(&self, layer: i32, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let move_button = |id, title, down, cx: &mut Context<Self>| {
            let target = self.adjacent_layer(layer, down);
            button(
                id,
                title,
                false,
                cx.listener(move |editor, _, window, cx| {
                    if let Some(target) = target {
                        editor.reorder_timeline_layer(layer, target, window, cx);
                    }
                }),
                cx,
            )
            .disabled(target.is_none())
            .flex_1()
            .border_1()
            .border_color(rgb(p.line))
        };
        form()
            .p(px(FORM_PADDING))
            .child(
                section("Layer", p).child(
                    div()
                        .flex()
                        .gap(px(8.0))
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(self.document.project.layer_label(layer)),
                        )
                        .child(button(
                            "rename-active-layer",
                            "Rename",
                            false,
                            cx.listener(move |editor, _, window, cx| {
                                editor.rename_layer(layer, window, cx);
                            }),
                            cx,
                        )),
                ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(move_button("raise-active-layer", "Move up", false, cx))
                    .child(move_button("lower-active-layer", "Move down", true, cx)),
            )
            .when(self.can_remove_layer(layer), |form| {
                form.child(div().flex().child(button(
                    "delete-active-layer",
                    "Delete empty layer",
                    false,
                    cx.listener(move |editor, _, _, cx| {
                        editor.remove_empty_layer(layer, cx);
                    }),
                    cx,
                )))
            })
    }

    fn subtitle_text_input(&self, cue: u64, split: bool, cx: &Context<Self>) -> Div {
        super::text_input::unicode_word_selection(div(), self.inspector.field(Field::Text))
            .key_context("SubtitleCaption")
            .on_action(|_: &FocusNextField, window, _| window.focus_next())
            .on_action(|_: &FocusPreviousField, window, _| window.focus_prev())
            .when(split, |field| {
                super::text_input::split_on_input_click(
                    field,
                    self.inspector.field(Field::Text),
                    cx.entity().downgrade(),
                    cue,
                )
            })
            .child(self.inspector.input(Field::Text).h(px(100.0)))
    }

    fn style_text_input(&self, cue: &Cue, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let selection = self.inspector.selected_text(cue);
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(24.0))
                    .child(section_title("Subtitle text", p))
                    .when(selection.is_some(), |row| {
                        row.child(icon_button(
                            "clear-text-selection",
                            "x",
                            IconLabel::None,
                            false,
                            cx.listener(|editor, _, window, cx| {
                                editor.deselect_subtitle_text(window, cx)
                            }),
                            cx,
                        ))
                    }),
            )
            .child(self.subtitle_text_input(cue.id, false, cx))
    }

    fn caption_controls(&self, cue: &Cue, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let id = cue.id;
        let vector = ass_drawing::is_drawing(cue);
        let content = if let Some(shape) = &cue.shape {
            section(shape.kind.label(), p)
                .child(
                    div()
                        .flex()
                        .gap(px(8.0))
                        .child(labeled_input(
                            "Width",
                            self.numeric_field(Field::ShapeWidth, "shape-width", cx),
                            p,
                        ))
                        .child(labeled_input(
                            "Height",
                            self.numeric_field(Field::ShapeHeight, "shape-height", cx),
                            p,
                        )),
                )
                .child(self.path_key_controls(cx))
                .child(self.edit_path_button(cx))
        } else if vector {
            section("Vector path", p).child(self.edit_path_button(cx))
        } else {
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(section_title("Subtitle text", p))
                .child(self.subtitle_text_input(
                    id,
                    self.preview_tool == super::vector_preview::Tool::Split,
                    cx,
                ))
        };
        form()
            .child(content)
            .when(!vector, |form| {
                form.children(self.soft_break_controls(cue, cx))
            })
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
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(field_label("Speaker", p))
                    .child(self.speaker_select(false, cx)),
            )
            .child(
                section_break(p).child(self.details(Details::Cue, "Cue details", cx, |cx| {
                    div().flex().flex_col().gap(px(8.0)).child(labeled_input(
                        "Layer",
                        self.numeric_field(Field::Layer, "scrub-layer", cx),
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

    fn margin_controls(&self, cue: &Cue, cx: &mut Context<Self>) -> Div {
        let canvas = f64::from(self.document.project.width);
        let margin = (1.0 - cue.sample(Property::Width, self.playback.time)) * canvas * 0.5;
        let current = cue.layout.margins.unwrap_or([margin, margin, 0.0]);
        let id = cue.id;
        section("Margins", palette(cx)).child(
            super::value_field::row().children(
                ["Left", "Right", "Vertical"]
                    .into_iter()
                    .enumerate()
                    .map(|(index, title)| {
                        super::value_field::ValueField::number(
                            format!("margin-{id}-{index}"),
                            title,
                            current[index],
                            "px",
                            1,
                            cx,
                            move |value, editor, _, cx| {
                                if !(0.0..=32768.0).contains(&value) {
                                    return false;
                                }
                                let time = editor.playback.time;
                                let canvas = f64::from(editor.document.project.width);
                                let Some(cue) = editor.cue_mut().filter(|cue| cue.id == id) else {
                                    return false;
                                };
                                let mut margins = cue.layout.margins.unwrap_or(current);
                                margins[index] = value;
                                if margins[0] + margins[1] >= canvas {
                                    return false;
                                }
                                cue.layout.margins = Some(margins);
                                if index < 2 {
                                    cue.move_property(
                                        Property::Width,
                                        time,
                                        (canvas - margins[0] - margins[1]) / canvas,
                                        false,
                                    );
                                }
                                editor.note_change(cx);
                                true
                            },
                        )
                    }),
            ),
        )
    }

    fn edit_path_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let editing = self.preview_tool == super::vector_preview::Tool::EditPath;
        button(
            "edit-shape-path",
            if editing {
                "Finish path edit"
            } else {
                "Edit path"
            },
            editing,
            cx.listener(|editor, _, window, cx| editor.toggle_path_edit(window, cx)),
            cx,
        )
    }

    pub(super) fn path_key_at_frame(&self, time: f64) -> Option<usize> {
        let cue = self.cue()?;
        let frame = self.document.project.frame(time);
        cue.shape
            .as_ref()?
            .keys
            .iter()
            .enumerate()
            .filter(|(_, key)| {
                cue.start + key.at <= cue.end
                    && self.document.project.frame(cue.start + key.at) == frame
            })
            .min_by(|(_, a), (_, b)| {
                (cue.start + a.at - time)
                    .abs()
                    .total_cmp(&(cue.start + b.at - time).abs())
            })
            .map(|(index, _)| index)
    }

    pub(super) fn path_edit_time(&self) -> f64 {
        self.cue()
            .and_then(|cue| {
                let index = self.path_key_at_frame(self.playback.time)?;
                Some(cue.start + cue.shape.as_ref()?.keys[index].at)
            })
            .unwrap_or(self.playback.time)
    }

    pub(super) fn toggle_path_key_at(&mut self, time: f64, cx: &mut Context<Self>) {
        let existing = self.path_key_at_frame(time);
        let Some(cue) = self.cue_mut() else { return };
        if !(cue.start..=cue.end).contains(&time) {
            return;
        }
        let local = cue.local(time);
        let Some(shape) = cue.shape.as_mut() else {
            return;
        };
        if let Some(index) = existing {
            shape.remove_key(index);
        } else {
            shape.add_key(local);
        }
        self.note_change(cx);
    }

    fn path_key_controls(&self, cx: &mut Context<Self>) -> Div {
        let adjacent = |forward: bool| {
            let cue = self.cue()?;
            let frame = self.document.project.frame(self.playback.time);
            let mut times = cue
                .shape
                .as_ref()?
                .keys
                .iter()
                .map(|key| cue.start + key.at)
                .filter(|&time| time <= cue.end);
            if forward {
                times.find(|&time| self.document.project.frame(time) > frame)
            } else {
                times
                    .rev()
                    .find(|&time| self.document.project.frame(time) < frame)
            }
        };
        let path_key =
            self.playback.clock.is_none() && self.path_key_at_frame(self.playback.time).is_some();
        let p = palette(cx);
        let step = |forward: bool, cx: &Context<Self>| {
            let target = adjacent(forward);
            let (id, icon, label) = if forward {
                ("path-next", "player-track-next", "Next path keyframe")
            } else {
                (
                    "path-previous",
                    "player-track-prev",
                    "Previous path keyframe",
                )
            };
            icon_button(
                id,
                icon,
                IconLabel::Hint(label),
                false,
                cx.listener(move |editor, _, window, cx| {
                    if let Some(time) = target {
                        editor.seek(time, window, cx);
                        editor.reveal_time();
                    }
                }),
                cx,
            )
            .disabled(target.is_none() || self.playback.clock.is_some())
        };
        div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .child(div().flex_1().child(field_label("Path keyframes", p)))
            .child(step(false, cx))
            .child(
                icon_button(
                    "path-toggle-key",
                    if path_key {
                        "keyframe-filled"
                    } else {
                        "keyframe"
                    },
                    IconLabel::Hint(if path_key {
                        "Remove path keyframe"
                    } else {
                        "Add path keyframe"
                    }),
                    path_key,
                    cx.listener(|editor, _, window, cx| {
                        editor.focus.focus(window);
                        editor.toggle_path_key_at(editor.playback.time, cx);
                        editor
                            .inspector
                            .sync(editor.cue(), editor.playback.time, true, window, cx);
                    }),
                    cx,
                )
                .disabled(
                    self.playback.clock.is_some()
                        || !self
                            .cue()
                            .is_some_and(|cue| (cue.start..=cue.end).contains(&self.playback.time)),
                ),
            )
            .child(step(true, cx))
    }

    fn change_placement(&mut self, reset: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (time, auto_key) = (self.playback.time, self.auto_key);
        if let Some(cue) = self.cue_mut() {
            if reset {
                cue.reset_placement();
            } else {
                if crate::formats::automatic_placement(cue) {
                    cue.layout.automatic_placement = Some(false);
                }
                cue.center_in_frame(time, auto_key);
            }
            self.key = None;
            self.graph_range = None;
            self.note_change(cx);
            self.inspector
                .sync(self.cue(), self.playback.time, true, window, cx);
        }
    }

    pub(super) fn text_toolbar(&self, cx: &mut Context<Self>) -> Div {
        let cue = self.cue().filter(|cue| !ass_drawing::is_drawing(cue));
        let enabled = cue.is_some();
        let p = palette(cx);
        let emphasis =
            |style: Emphasis, active, field: fn(&mut Cue) -> &mut bool, cx: &mut Context<Self>| {
                let active = cue
                    .and_then(|cue| {
                        self.inspector
                            .selected_text(cue)
                            .map(|selection| style.active(cue, selection.start))
                    })
                    .unwrap_or(active);
                toolbar_choice_button(style.name().1, active, cx)
                    .disabled(!enabled)
                    .when(!enabled, |button| button.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.has_selected_text() {
                            this.toggle_selected_emphasis(style, cx);
                        } else if matches!(style, Emphasis::Bold)
                            && let Some(cue) = this.cue().filter(|cue| !cue.text.is_empty())
                        {
                            let weight = if Emphasis::Bold.active(cue, 0) {
                                400
                            } else {
                                700
                            };
                            this.set_font_weight(cue.id, weight, cx);
                        } else if let Some(cue) = this.cue_mut() {
                            let value = field(cue);
                            *value = !*value;
                            this.note_change(cx);
                        }
                    }))
            };
        let weight = cue.map(|cue| {
            let at = self
                .inspector
                .selected_text(cue)
                .map_or(0, |range| range.start);
            ass_inline::font_weight_at(cue, at)
        });
        let mut weights = [
            (100, "Thin"),
            (200, "Extra light"),
            (300, "Light"),
            (400, "Regular"),
            (500, "Medium"),
            (600, "Semibold"),
            (700, "Bold"),
            (800, "Extra bold"),
            (900, "Black"),
        ]
        .map(|(value, label)| Choice::new(value, label))
        .to_vec();
        if let Some(weight) = weight
            && (!(100..=900).contains(&weight) || !weight.is_multiple_of(100))
        {
            weights.push(Choice::new(weight, weight.to_string()));
        }
        let cue_id = cue.map(|cue| cue.id);
        let alignment = cue.map(cue_alignment);
        let horizontal = (alignment.unwrap_or(0) / 3) * 3;
        let group = || div().flex().flex_none().items_center().gap(px(6.0));
        let slot = |width| div().w(px(width)).flex_none();
        let disabled_field = |id| {
            Button::new(id)
                .small()
                .outline()
                .w_full()
                .h(TOOLBAR_CONTROL_HEIGHT)
                .disabled(true)
        };

        div()
            .flex()
            .items_center()
            .justify_center()
            .flex_wrap()
            .max_w_full()
            .gap(px(6.0))
            .p(px(5.0))
            .bg(rgb(p.panel))
            .rounded(super::theme::radii(cx).control)
            .occlude()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .child(
                group()
                    .child(
                        slot(164.0)
                            .children(cue.map(|cue| {
                                self.inspector.font.view(
                                    self.inspector.font_family(cue),
                                    TOOLBAR_CONTROL_HEIGHT,
                                    cx,
                                )
                            }))
                            .when(!enabled, |field| {
                                field.child(SelectorTrigger::new(
                                    disabled_field("inactive-font"),
                                    "Font",
                                    Palette { text: p.muted, ..p },
                                ))
                            }),
                    )
                    .child(
                        slot(116.0).when(!enabled, |slot| slot.opacity(0.65)).child(
                            Selector::new(
                                "subtitle-font-weight",
                                "Weight",
                                cx.entity().downgrade(),
                                move |weight, editor, _, cx| {
                                    if let Some(id) = cue_id {
                                        editor.set_font_weight(id, weight, cx);
                                    }
                                },
                            )
                            .width(px(116.0))
                            .height(TOOLBAR_CONTROL_HEIGHT)
                            .group("", weights)
                            .selected(weight)
                            .disabled(cue.is_none_or(|cue| cue.text.is_empty())),
                        ),
                    )
                    .child(slot(104.0).when_else(
                        enabled,
                        |field| {
                            let focus = self
                                .inspector
                                .number(Field::ToolbarSize)
                                .state
                                .focus_handle(cx);
                            field
                                .on_mouse_up(MouseButton::Left, move |event, window, cx| {
                                    if event.click_count == 2
                                        && !event.modifiers.shift
                                        && focus.is_focused(window)
                                    {
                                        focus.dispatch_action(&SelectAll, window, cx);
                                    }
                                })
                                .child(
                                    self.numeric_field(Field::ToolbarSize, "toolbar-font-size", cx)
                                        .h(TOOLBAR_CONTROL_HEIGHT)
                                        .line_height(px(15.0)),
                                )
                        },
                        |field| {
                            field.child(
                                disabled_field("inactive-font-size")
                                    .child(button_label("Size", p.muted)),
                            )
                        },
                    )),
            )
            .child(div().flex().items_center().gap(px(4.0)).children([
                emphasis(
                    Emphasis::Bold,
                    weight.is_some_and(|weight| weight >= 600),
                    |cue| &mut cue.bold,
                    cx,
                ),
                emphasis(
                    Emphasis::Italic,
                    cue.is_some_and(|cue| cue.italic),
                    |cue| &mut cue.italic,
                    cx,
                ),
                emphasis(
                    Emphasis::Underline,
                    cue.is_some_and(|cue| cue.underline),
                    |cue| &mut cue.underline,
                    cx,
                ),
                emphasis(
                    Emphasis::Strike,
                    cue.is_some_and(|cue| cue.strike),
                    |cue| &mut cue.strike,
                    cx,
                ),
            ]))
            .child(
                group()
                    .child(slot(92.0).when_else(
                        enabled,
                        |field| field.child(self.inspector.colors[0].clone()),
                        |field| {
                            field.child(
                                disabled_field("inactive-fill")
                                    .child(button_label("Fill", p.muted)),
                            )
                        },
                    ))
                    .child(self.alignment_buttons(
                        alignment,
                        [
                            ("align-left", horizontal),
                            ("align-center", horizontal + 1),
                            ("align-right", horizontal + 2),
                        ],
                        toolbar_choice_button,
                        cx,
                    )),
            )
    }

    fn appearance_controls(&self, cue: &Cue, cx: &mut Context<Self>) -> Div {
        use Property::*;

        let p = palette(cx);
        let vector = ass_drawing::is_drawing(cue);
        section(
            if vector {
                "Fill & stroke"
            } else {
                "Appearance"
            },
            p,
        )
        .when(!vector, |section| {
            section.border_t_1().border_color(rgb(p.line)).pt(px(12.0))
        })
        .child(self.properties(
            cue,
            if self.has_selected_text() {
                &[StrokeColor, Outline, Opacity]
            } else {
                &[FillColor, StrokeColor, Outline, Opacity]
            },
            cx,
        ))
        .child(
            self.details(Details::Appearance, "Fill, stroke & shadow", cx, |cx| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(self.properties(
                        cue,
                        if vector {
                            &[FillOpacity]
                        } else {
                            &[FillOpacity, SecondaryColor, SecondaryOpacity]
                        },
                        cx,
                    ))
                    .child(
                        labeled_group("Stroke", p)
                            .child(self.properties(cue, &[StrokeOpacity, OutlineX, OutlineY], cx))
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
        let vector = ass_drawing::is_drawing(cue);
        let alignment = cue_alignment(cue);
        let horizontal = (alignment / 3) * 3;
        let vertical = alignment % 3;
        section("Placement", p)
            .child(self.properties(
                cue,
                if vector {
                    &[Property::X, Property::Y, Property::RotationZ]
                } else {
                    &Property::TRANSFORM[..4]
                },
                cx,
            ))
            .child(
                choice_row(
                    if vector {
                        "Horizontal anchor"
                    } else {
                        "Horizontal alignment"
                    },
                    p,
                )
                .child(self.alignment_buttons(
                    Some(alignment),
                    [
                        ("align-left", horizontal),
                        ("align-center", horizontal + 1),
                        ("align-right", horizontal + 2),
                    ],
                    choice_button,
                    cx,
                )),
            )
            .child(
                choice_row("Vertical anchor", p).child(self.alignment_buttons(
                    Some(alignment),
                    [
                        ("layout-align-top", vertical + 6),
                        ("layout-align-middle", vertical + 3),
                        ("layout-align-bottom", vertical),
                    ],
                    choice_button,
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
            .when(!vector, |section| {
                section.child(
                    button(
                        "automatic-placement",
                        "Automatic placement",
                        crate::formats::automatic_placement(cue),
                        cx.listener(|editor, _, window, cx| {
                            if let Some(cue) = editor.cue_mut() {
                                cue.layout.automatic_placement =
                                    Some(!crate::formats::automatic_placement(cue));
                                editor.note_change(cx);
                                editor.inspector.sync(
                                    editor.cue(),
                                    editor.playback.time,
                                    true,
                                    window,
                                    cx,
                                );
                            }
                        }),
                        cx,
                    )
                    .w_full()
                    .border_1()
                    .border_color(rgb(p.line)),
                )
            })
            .child(self.details(
                Details::Transform,
                if vector {
                    "Transform"
                } else {
                    "Transform & wrapping"
                },
                cx,
                |cx| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(self.properties(cue, &Property::TRANSFORM[4..], cx))
                        .when(cue.shape.is_some(), |form| {
                            form.child(labeled_input(
                                "Baseline offset",
                                self.numeric_field(Field::ShapeBaseline, "shape-baseline", cx),
                                p,
                            ))
                        })
                        .when(!vector, |form| {
                            let id = cue.id;
                            form.child(field_label("Wrapping", p)).child(
                                Selector::new(
                                    "cue-wrap-mode",
                                    "Project default",
                                    cx.entity().downgrade(),
                                    move |value: Option<u8>, editor, _, cx| {
                                        if let Some(cue) =
                                            editor.cue_mut().filter(|cue| cue.id == id)
                                        {
                                            cue.layout.wrap_from_project = value.is_none();
                                            if let Some(value) = value {
                                                cue.layout.wrap = value;
                                            }
                                            editor.note_change(cx);
                                        }
                                    },
                                )
                                .group(
                                    "",
                                    super::subtitle_settings::wrapping_choices("Project default"),
                                )
                                .selected(Some(
                                    (!cue.layout.wrap_from_project).then_some(cue.layout.wrap),
                                )),
                            )
                        })
                },
            ))
    }

    fn clipping_controls(&self, cue: &Cue, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let vector = ass_drawing::clip_inverse(cue);
        section_break(p).child(self.details(Details::Clipping, "Clipping", cx, |cx| {
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .when(vector.is_none(), |controls| {
                    controls.child(self.properties(cue, Property::CLIP, cx))
                })
                .child(
                    div()
                        .flex()
                        .gap(px(6.0))
                        .when(vector.is_some(), |row| {
                            row.child(self.mask_edit_button("inspector-edit-mask", cx))
                        })
                        .child(button(
                            "draw-mask",
                            if vector.is_some() {
                                "Redraw mask"
                            } else {
                                "Draw mask"
                            },
                            self.preview_tool == super::vector_preview::Tool::Mask,
                            cx.listener(|this, _, window, cx| {
                                if let Some(start) = this
                                    .cue()
                                    .filter(|cue| !cue.contains(this.playback.time))
                                    .map(|cue| cue.start)
                                {
                                    this.seek(start, window, cx);
                                }
                                this.choose_preview_tool(
                                    super::vector_preview::Tool::Mask,
                                    window,
                                    cx,
                                );
                            }),
                            cx,
                        )),
                )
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
        alignment: Option<u8>,
        choices: [(&'static str, u8); 3],
        make_button: fn(&'static str, bool, &App) -> Button,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .gap(px(4.0))
            .children(choices.map(|(glyph, value)| {
                make_button(glyph, alignment == Some(value), cx)
                    .disabled(alignment.is_none())
                    .when(alignment.is_none(), |button| button.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(cue) = this.cue_mut() {
                            cue.layout.alignment = value + 1;
                            for change in cue
                                .layout
                                .formatting
                                .iter_mut()
                                .flat_map(|block| &mut block.changes)
                            {
                                if let Change::Alignment(alignment) = change {
                                    *alignment = value + 1;
                                }
                            }
                            this.note_change(cx);
                        }
                    }))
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
        let selection = self.inspector.selected_text(cue).is_some();
        let active = !selection && self.property == property;
        let playing = !self.show_playhead_keys();
        let key_here = !playing && self.key_at_frame(property, self.playback.time).is_some();
        let toggle_enabled =
            playing || key_here || (cue.start..=cue.end).contains(&self.playback.time);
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
        let in_toolbar = !ass_drawing::is_drawing(cue) && property == Property::FillColor;
        let input = if in_toolbar {
            let [r, g, b] = self
                .inspector
                .value_at(cue, property, self.playback.time)
                .rgb();
            div()
                .text_size(px(12.0))
                .text_color(rgb(p.muted))
                .child(format!("#{r:02X}{g:02X}{b:02X}"))
                .into_any_element()
        } else if let Some(index) = Property::COLORS.iter().position(|&p| p == property) {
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
            .when(!selection, |row| {
                row.child(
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
                                    .tooltip(format!(
                                        "Show {} curve",
                                        property.label().to_lowercase()
                                    ))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.focus.focus(window);
                                        this.choose_property(property, cx);
                                    })),
                            )
                        }),
                )
            })
    }
}

fn cue_alignment(cue: &Cue) -> u8 {
    let alignment = cue
        .layout
        .formatting
        .iter()
        .flat_map(|block| &block.changes)
        .find_map(|change| match change {
            Change::Alignment(value) => Some(*value),
            _ => None,
        })
        .unwrap_or(cue.layout.alignment);
    alignment.clamp(1, 9) - 1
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

fn choice_button(glyph: &'static str, active: bool, cx: &App) -> Button {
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
}

fn toolbar_choice_button(glyph: &'static str, active: bool, cx: &App) -> Button {
    let p = palette(cx);
    let foreground = if active { p.accent_text() } else { p.text };
    button_base(glyph, active, p, foreground, cx)
        .size(TOOLBAR_CONTROL_HEIGHT)
        .icon(icon(glyph).text_color(rgb(foreground)))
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
    div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(section_title(title, p))
}

fn section_title(title: &'static str, p: Palette) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(13.0))
        .text_color(rgb(p.text))
        .child(title)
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
