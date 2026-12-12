mod layout;
mod toolbar;
mod view;

use std::ops::Range;

use gpui::{prelude::*, *};
use gpui_component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{Disableable, Selectable, Sizable};

use super::color_input::{ColorEvent, ColorInput};
use super::inspector_font::FontPicker;
use super::number_input;
use super::scrolling::{ScrollThumb, THUMB_TARGET};
use super::theme::{Palette, palette};
use super::{Editor, button_label, icon};
use crate::formats::ass::drawing as ass_drawing;
use crate::model::inline::{self, Emphasis};
use crate::model::{Cue, Property, Value, formatting::Change, parse_time, timecode};

const FORM_WIDTH: f32 = 420.0;
const FORM_PADDING: f32 = 12.0;
const SCROLL_PADDING: f32 = THUMB_TARGET + 4.0;
pub(super) const MAX_WIDTH: f32 = FORM_WIDTH + FORM_PADDING + SCROLL_PADDING + 1.0;
const VALUE_WIDTH: f32 = 84.0;
const KEY_BUTTON_WIDTH: f32 = 19.0;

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
pub(super) enum InspectorTab {
    Caption,
    Style,
    Layout,
}

impl InspectorTab {
    const ALL: [Self; 3] = [Self::Caption, Self::Style, Self::Layout];

    fn label(self, vector: bool) -> &'static str {
        match self {
            Self::Caption if vector => "Shape",
            Self::Style if vector => "Paint",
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
    pub(super) compact: bool,
    pub(super) tab: InspectorTab,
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
            compact: false,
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

    fn input(&self, field: Field) -> Input {
        Input::new(self.field(field)).tab_index(0)
    }
}

impl Editor {
    pub(super) fn text_run<'a>(&'a self, cue: &'a Cue, byte: usize) -> inline::Run<'a> {
        inline::Run::at(cue, byte, &self.document.project.styles)
    }

    pub(super) fn font_family<'a>(&'a self, cue: &'a Cue) -> &'a str {
        self.inspector
            .selected_text(cue)
            .map_or(cue.font.as_str(), |selection| {
                self.text_run(cue, selection.start).font()
            })
    }

    fn value_at(&self, cue: &Cue, property: Property, time: f64) -> Value {
        self.inspector
            .selected_text(cue)
            .filter(|_| property.inline())
            .map_or_else(
                || cue.value(property, time),
                |selection| self.text_run(cue, selection.start).value(property, time),
            )
    }

    fn number_at(&self, field: Field, cue: &Cue, time: f64) -> f64 {
        match field.model_field() {
            Field::Value(property) => self.value_at(cue, property, time).scalar(),
            _ => field.number(cue, time),
        }
    }

    pub(super) fn sync_inspector(&self, time: f64, force: bool, window: &mut Window, cx: &mut App) {
        let Some(cue) = self.cue() else { return };
        for (field, input) in &self.inspector.inputs {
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
        for (field, input) in &self.inspector.numbers {
            if force || !input.state.read(cx).focus_handle(cx).is_focused(window) {
                input.sync(self.number_at(*field, cue, time), window, cx);
            }
        }
        for (state, fields) in self.inspector.colors.iter().zip(Property::COLORS) {
            let [r, g, b] = self.value_at(cue, fields, time).rgb();
            let color = u32::from_be_bytes([0, r, g, b]);
            if state.read(cx).value() != color {
                state.update(cx, |state, cx| state.sync(color, window, cx));
            }
        }
    }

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
            self.sync_inspector(self.playback.time, false, window, cx);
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
            && let Some(cue) = self.cue()
        {
            let enabled = !style.active(self.text_run(cue, range.start));
            let Some(cue) = self.cue_mut() else { return };
            style.set(cue, range, enabled);
            self.note_change(cx);
        }
    }

    fn set_font_weight(&mut self, id: u64, weight: u16, cx: &mut Context<Self>) {
        let selection = self
            .cue()
            .and_then(|cue| self.inspector.selected_text(cue))
            .cloned();
        if self.selected != Some(id) {
            return;
        }
        let ids = self.selected_cue_ids();
        for cue in &mut self.document.project.cues {
            if cue.shape.is_some()
                || !ids.contains(&cue.id)
                || (selection.is_some() && cue.id != id)
            {
                continue;
            }
            let range = selection.clone().unwrap_or(0..cue.text.len());
            inline::set_font_weight(cue, range, weight);
        }
        self.note_change(cx);
    }

    fn set_selection_value(
        &mut self,
        property: Property,
        value: Value,
        cx: &mut Context<Self>,
    ) -> bool {
        let time = self.playback.time;
        let Some(selection) = self
            .cue()
            .and_then(|cue| self.inspector.selected_text(cue))
            .cloned()
        else {
            if self.inspector.tab != InspectorTab::Style || !property.inline() {
                return false;
            }
            let ids = self.selected_cue_ids();
            if ids.len() < 2 {
                return false;
            }
            let local = self.cue().map_or(0., |cue| cue.local(time));
            for cue in &mut self.document.project.cues {
                if ids.contains(&cue.id) {
                    let at = (cue.start + local).min(cue.end);
                    cue.set(property, at, value, self.auto_key);
                }
            }
            self.choose_property(property, cx);
            self.note_change(cx);
            return true;
        };
        if let Some(cue) = self.cue_mut()
            && inline::set_value(cue, selection, property, value, time)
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
        if selection.is_none() {
            let ids = self.selected_cue_ids();
            if ids.len() > 1 {
                for cue in &mut self.document.project.cues {
                    if ids.contains(&cue.id) && cue.shape.is_none() {
                        cue.font = family.to_owned();
                    }
                }
                self.note_change(cx);
                return;
            }
        }
        let Some(cue) = self.cue_mut() else {
            return;
        };
        if let Some(selection) = selection {
            inline::set_font(cue, selection, family);
        } else if cue.font != family {
            cue.font = family.to_owned();
        } else {
            return;
        }
        self.note_change(cx);
    }

    pub(super) fn select_inspector_tab(
        &mut self,
        tab: InspectorTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.inspector.tab != tab {
            self.color_sample = None;
            if tab != InspectorTab::Style {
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
            self.number_at(field, cue, self.playback.time),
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
        let delta = if window.modifiers().shift {
            delta * 0.1
        } else {
            delta
        };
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
            self.sync_property_inputs(field, cue, window, cx);
        }
        true
    }

    fn sync_property_inputs(&self, field: Field, cue: &Cue, window: &mut Window, cx: &mut App) {
        self.inspector.number(field).sync(
            self.number_at(field, cue, self.playback.time),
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
                self.number_at(linked, cue, self.playback.time),
                window,
                cx,
            );
        }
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
                                (self.number_at(field, cue, self.playback.time) - value).abs()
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
            self.sync_inspector(self.playback.time, false, window, cx);
        }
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

    fn property_slider(
        &self,
        cue: &Cue,
        property: Property,
        active: bool,
        mixed: bool,
        cx: &Context<Self>,
    ) -> Div {
        let (lo, hi) = match property {
            Property::Opacity
            | Property::FillOpacity
            | Property::ShadowOpacity
            | Property::SecondaryOpacity
            | Property::StrokeOpacity => (0.0, 1.0),
            Property::Size => (1., 160.),
            Property::OutlineX | Property::OutlineY => (0., 20.),
            Property::ShearX | Property::ShearY => (-2., 2.),
            Property::X
            | Property::Y
            | Property::OriginX
            | Property::OriginY
            | Property::ClipLeft
            | Property::ClipTop
            | Property::ClipRight
            | Property::ClipBottom => (0., 1.),
            Property::Width => (0.01, 1.),
            Property::ScaleX | Property::ScaleY => (0.0, 2.0),
            Property::RotationZ | Property::RotationX | Property::RotationY => (-180.0, 180.0),
            Property::Blur | Property::Outline | Property::EdgeBlur => (0.0, 20.0),
            Property::Spacing | Property::ShadowX | Property::ShadowY => (-30.0, 30.0),
            _ => return div().flex_1(),
        };
        let p = palette(cx);
        let value = self.value_at(cue, property, self.playback.time).scalar();
        let lo = if value < lo { property.limits().0 } else { lo };
        let hi = if value > hi { property.limits().1 } else { hi };
        let fraction = relative(((value - lo) / (hi - lo)).clamp(0.0, 1.0) as f32);
        let bounds = std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
        let measure = bounds.clone();
        let ink = if active { p.accent } else { p.muted };
        let center = if self.inspector.compact { 7. } else { 12. };
        div()
            .when_else(
                self.inspector.compact,
                |d| d.w_full(),
                |d| d.flex_1().min_w(px(26.)),
            )
            .px(px(5.))
            .child(
                div()
                    .id(("property-slider", property as usize))
                    .relative()
                    .h(px(center * 2.))
                    .cursor(CursorStyle::ResizeLeftRight)
                    .child(
                        canvas(move |b, _, _| measure.set(b), |_, _, _, _| {})
                            .absolute()
                            .size_full(),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(px(center - 1.))
                            .w_full()
                            .h(px(2.))
                            .bg(rgb(p.line)),
                    )
                    .when(!mixed, |track| {
                        track
                            .child(
                                div()
                                    .absolute()
                                    .top(px(center - 1.))
                                    .w(fraction)
                                    .h(px(2.))
                                    .bg(rgb(ink)),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .left(fraction)
                                    .ml(px(-4.))
                                    .top(px(center - 4.))
                                    .size(px(8.))
                                    .rounded_full()
                                    .bg(rgb(ink)),
                            )
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |editor, event: &MouseDownEvent, window, cx| {
                            let b = bounds.get();
                            let width = f64::from(f32::from(b.size.width));
                            if width <= 0.0 {
                                return;
                            }
                            let delta = f64::from(f32::from(event.position.x - b.origin.x));
                            let near_thumb =
                                !mixed && (delta - width * (value - lo) / (hi - lo)).abs() <= 5.;
                            let (origin, initial, scale) = if event.modifiers.shift {
                                (event.position.x, value, 0.1)
                            } else if near_thumb {
                                (event.position.x, value, 1.)
                            } else {
                                (b.origin.x, lo, 1.)
                            };
                            editor.begin_adjustment(
                                origin,
                                initial,
                                scale * (hi - lo) / width,
                                window,
                                cx,
                                move |v, editor, window, cx| {
                                    let v = v.clamp(lo, hi);
                                    if !mixed
                                        && editor.cue().is_some_and(|cue| {
                                            editor
                                                .value_at(cue, property, editor.playback.time)
                                                .scalar()
                                                == v
                                        })
                                    {
                                        return;
                                    }
                                    editor.set_inspector_value(property, v, cx);
                                    if let Some(cue) = editor.cue() {
                                        editor.sync_property_inputs(
                                            Field::Value(property),
                                            cue,
                                            window,
                                            cx,
                                        );
                                    }
                                },
                            );
                            editor.drag_adjustment(event.position.x, window, cx);
                        }),
                    ),
            )
    }

    fn property_row(&self, cue: &Cue, property: Property, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = palette(cx);
        let selection = self.inspector.selected_text(cue).is_some();
        let active = !selection && self.property == property;
        let mixed = if let Some(range) = self.inspector.selected_text(cue) {
            inline::mixed(
                cue,
                range,
                property,
                self.playback.time,
                &self.document.project.styles,
            )
        } else if self.inspector.tab == InspectorTab::Style {
            let ids = self.selected_cue_ids();
            let at = cue.local(self.playback.time);
            ids.len() > 1
                && self.document.project.cues.iter().any(|other| {
                    ids.contains(&other.id)
                        && other.value(property, other.start + at)
                            != cue.value(property, self.playback.time)
                })
        } else {
            false
        };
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
            let [r, g, b] = self.value_at(cue, property, self.playback.time).rgb();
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
            .gap(px(5.0))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .when_else(
                        self.inspector.compact,
                        |d| d.flex_col(),
                        |d| d.items_center().gap(px(5.)),
                    )
                    .child(
                        div()
                            .when(!self.inspector.compact, |d| d.w(px(100.)).flex_none())
                            .line_height(px(14.0))
                            .text_size(px(12.0))
                            .text_color(rgb(if active { p.accent_text() } else { p.text }))
                            .child(property.label())
                            .when(mixed, |label| {
                                label.child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(rgb(p.muted))
                                        .child("Mixed"),
                                )
                            }),
                    )
                    .when(!property.is_color(), |row| {
                        row.child(self.property_slider(cue, property, active, mixed, cx))
                    }),
            )
            .child(
                div()
                    .w(px(if property.is_color() {
                        92.
                    } else {
                        VALUE_WIDTH
                    }))
                    .flex_none()
                    .child(input),
            )
            .when(!selection, |row| {
                let animated = cue
                    .tracks
                    .get(&property)
                    .is_some_and(|t| !t.keys.is_empty());
                let controls = div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .flex_none()
                    .w(px(KEY_BUTTON_WIDTH * 4.))
                    .when(
                        cue.style
                            .as_ref()
                            .and_then(|n| self.document.project.styles.get(n))
                            .is_some_and(|style| {
                                style.value(property).is_some()
                                    && cue.tracks.get(&property).is_some_and(|t| {
                                        t.keys.is_empty()
                                            && (cue.style_overrides.contains(&property)
                                                || !style.inherited(property, t))
                                    })
                            }),
                        |row| {
                            row.child(
                                Button::new(("reset-style-value", property as usize))
                                    .small()
                                    .ghost()
                                    .w(px(KEY_BUTTON_WIDTH))
                                    .px(px(0.))
                                    .icon(icon("x"))
                                    .tooltip("Restore this property from each selected cue’s style")
                                    .on_click(cx.listener(move |editor, _, window, cx| {
                                        let ids = editor.selected_cue_ids();
                                        if editor
                                            .document
                                            .project
                                            .reset_style_property(&ids, property)
                                        {
                                            editor.note_change(cx);
                                            editor.sync_inspector(
                                                editor.playback.time,
                                                true,
                                                window,
                                                cx,
                                            );
                                        }
                                    })),
                            )
                        },
                    )
                    .when(animated, |group| {
                        group.child(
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
                    })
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
                                this.clear_key_selection();
                                this.toggle_key(property, cx);
                            },
                        )),
                    )
                    .when(!animated, |group| {
                        group.child(div().w(px(KEY_BUTTON_WIDTH)))
                    })
                    .when(animated, |group| {
                        group.child(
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
                    })
                    .child(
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
                                this.clear_key_selection();
                                this.show_tab(super::workspace::Tab::Timeline, window, cx);
                                this.choose_property(property, cx);
                            })),
                    );
                row.child(controls)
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
