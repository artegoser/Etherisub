use gpui::{prelude::*, *};
use gpui_component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_component::{Disableable, Sizable};

use crate::formats::ass::drawing as ass_drawing;
use crate::model::{Cue, Property};
use crate::ui::formatting::Section as FormatSection;
use crate::ui::theme::palette;
use crate::ui::{
    Editor, IconLabel, MONO, button, button_label, icon, icon_button, text_input, value_field,
    vector_preview,
};

use super::{
    Details, FORM_PADDING, Field, FocusNextField, FocusPreviousField, InspectorTab, SCROLL_PADDING,
    field_label, form, labeled_group, labeled_input, section, section_break, section_title,
};

impl Editor {
    pub(in crate::ui) fn inspector_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
        let header = self.inspector_header(selected, project_settings, cx);
        let fields = if project_settings {
            Some(
                form()
                    .child(self.subtitle_settings_panel(cx))
                    .child(section("Shared styles", p).child(self.style_library(None, cx))),
            )
        } else {
            selected.map(|cue| match tab {
                InspectorTab::Caption => self.caption_controls(cue, cx),
                InspectorTab::Style => form()
                    .when(!vector, |form| {
                        form.child(self.style_text_input(cue, cx))
                            .when(!self.has_selected_text(), |form| {
                                form.child(
                                    section("Shared styles", p)
                                        .child(self.style_library(Some(cue), cx)),
                                )
                            })
                            .children(self.animate_selection(cue, cx))
                            .when(self.has_selected_text() && !cue.has_karaoke(), |row| {
                                row.child(self.start_word_button(cue, cx))
                            })
                            .child(section("Typography", p).child(self.properties(
                                cue,
                                Property::TYPE,
                                cx,
                            )))
                    })
                    .child(self.appearance_controls(cue, cx)),
                InspectorTab::Layout => form()
                    .child(self.placement_controls(cue, cx))
                    .child(self.order_control(cue, cx))
                    .child(self.margin_controls(cue, cx))
                    .child(self.clipping_controls(cue, cx))
                    .children(self.formatting_section(cue, FormatSection::Layout, cx)),
                InspectorTab::Animation => self.animation_controls(cue, cx),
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

    fn animation_controls(&self, cue: &Cue, cx: &mut Context<Self>) -> Div {
        use crate::ui::selector::{Choice, Selector};
        let id = cue.id;
        let tracks: Vec<_> = cue
            .tracks
            .iter()
            .filter_map(|(&property, track)| (!track.keys.is_empty()).then_some(property))
            .collect();
        let mut add = Selector::new(
            "animate-property",
            "Animate property",
            cx.entity().downgrade(),
            move |property, editor, window, cx| {
                let Some(cue) = editor.cue().filter(|cue| cue.id == id) else {
                    return;
                };
                let time = if cue.contains(editor.playback.time) {
                    editor.playback.time
                } else {
                    cue.start
                };
                if editor.playback.clock.is_some() {
                    editor.toggle_play(window, cx);
                }
                if time != editor.playback.time {
                    editor.seek(time, window, cx);
                }
                if editor.key_at_frame(property, time).is_none() {
                    editor.toggle_key_at(property, time, cx);
                }
                editor.choose_property(property, cx);
                editor.focus.focus(window);
            },
        )
        .icon("plus");
        for (group, properties) in [
            ("Transform", Property::TRANSFORM),
            ("Typography", Property::TYPE),
            ("Appearance", Property::EFFECTS),
            ("Color", &Property::COLORS),
            ("Clipping", Property::CLIP),
        ] {
            if properties == Property::TYPE && ass_drawing::is_drawing(cue) {
                continue;
            }
            let choices = properties
                .iter()
                .filter(|p| !tracks.contains(p))
                .map(|&p| Choice::new(p, p.label()))
                .collect();
            add = add.group(group, choices);
        }
        let current = self.property;
        let local = cue.local(self.playback.time);
        let easing = cue
            .tracks
            .get(&current)
            .filter(|track| track.keys.len() > 1)
            .map(|track| {
                let index = self
                    .key
                    .unwrap_or_else(|| {
                        track
                            .keys
                            .partition_point(|k| k.at <= local)
                            .saturating_sub(1)
                    })
                    .min(track.keys.len() - 2);
                crate::ui::formatting::curve_control(
                    "cue-easing",
                    track.keys[index].curve,
                    id,
                    cx,
                    move |cue| Some(&mut cue.tracks.get_mut(&current)?.keys.get_mut(index)?.curve),
                )
            });
        let path_easing = cue
            .shape
            .as_ref()
            .filter(|s| s.keys.len() > 1)
            .map(|shape| {
                let index = shape
                    .keys
                    .partition_point(|k| k.at <= local)
                    .saturating_sub(1)
                    .min(shape.keys.len() - 2);
                section("Shape path", palette(cx)).child(crate::ui::formatting::curve_control(
                    "path-easing",
                    shape.keys[index].curve,
                    id,
                    cx,
                    move |cue| {
                        Some(
                            &mut std::sync::Arc::make_mut(&mut cue.shape.as_mut()?.keys)
                                .get_mut(index)?
                                .curve,
                        )
                    },
                ))
            });
        form()
            .when(cue.has_karaoke(), |row| {
                row.children(self.karaoke_controls(cue, cx))
            })
            .child(
                section("Keyframes", palette(cx))
                    .child(
                        value_field::row().child(add).child(
                            icon_button(
                                "position-key",
                                "keyframe",
                                IconLabel::Text("Key position"),
                                false,
                                cx.listener(move |editor, _, window, cx| {
                                    let Some(cue) = editor.cue().filter(|c| c.id == id) else {
                                        return;
                                    };
                                    let time = if cue.contains(editor.playback.time) {
                                        editor.playback.time
                                    } else {
                                        cue.start
                                    };
                                    if editor.playback.clock.is_some() {
                                        editor.toggle_play(window, cx);
                                    }
                                    if time != editor.playback.time {
                                        editor.seek(time, window, cx);
                                    }
                                    let missing = [Property::X, Property::Y]
                                        .map(|p| editor.key_at_frame(p, time).is_none());
                                    if let Some(cue) = editor.cue_mut()
                                        && missing.contains(&true)
                                    {
                                        cue.layout.automatic_placement = Some(false);
                                        for (p, add) in
                                            [Property::X, Property::Y].into_iter().zip(missing)
                                        {
                                            if add {
                                                let local = cue.local(time);
                                                if cue
                                                    .tracks
                                                    .get(&p)
                                                    .is_some_and(|t| !t.keys.is_empty())
                                                {
                                                    cue.track_mut(p).insert_sample(local);
                                                } else {
                                                    let value = cue.sample(p, time);
                                                    cue.set_value(p, time, value, true);
                                                }
                                            }
                                        }
                                        editor.note_change(cx);
                                    }
                                    editor.choose_property(Property::X, cx);
                                    editor.focus.focus(window);
                                }),
                                cx,
                            )
                            .tooltip(
                                "Double-click the path to add a key · Shift-drag to mirror handles",
                            ),
                        ),
                    )
                    .children(self.track_actions(cx))
                    .child(self.properties(cue, &tracks, cx))
                    .children(easing),
            )
            .children(path_easing)
            .children(self.formatting_section(cue, FormatSection::Animation, cx))
            .when(!cue.has_karaoke(), |row| {
                row.children(self.karaoke_controls(cue, cx))
            })
    }

    fn inspector_header(
        &self,
        selected: Option<&Cue>,
        project_settings: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = palette(cx);
        let tab = self.inspector.tab;
        let vector = selected.is_some_and(ass_drawing::is_drawing);
        div()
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
            })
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
        text_input::unicode_word_selection(div(), self.inspector.field(Field::Text))
            .key_context("SubtitleCaption")
            .on_action(|_: &FocusNextField, window, _| window.focus_next())
            .on_action(|_: &FocusPreviousField, window, _| window.focus_prev())
            .when(split, |field| {
                text_input::split_on_input_click(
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
                    .when_some(selection, |row, bytes| {
                        row.child(value_field::label(
                            format!("{} selected", cue.text[bytes.clone()].chars().count()),
                            cx,
                        ))
                    })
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
            .when_some(selection.cloned(), |row, bytes| {
                use crate::ui::selector::{Choice, Selector};
                let id = cue.id;
                let selected = self
                    .text_run(cue, bytes.start)
                    .style_name()
                    .map(str::to_owned);
                row.child(
                    Selector::new(
                        "selection-style",
                        "Style selected text",
                        cx.entity().downgrade(),
                        move |name: String, editor, window, cx| {
                            if let Some(cue) = editor.cue_mut().filter(|cue| cue.id == id) {
                                let change = if name.is_empty() {
                                    crate::model::formatting::Change::Inherit(
                                        crate::model::document::Attribute::Style,
                                    )
                                } else {
                                    crate::model::formatting::Change::ResetStyle(Some(name))
                                };
                                crate::model::inline::apply(cue, bytes.clone(), change);
                                editor.note_change(cx);
                                editor.sync_inspector(editor.playback.time, false, window, cx);
                            }
                        },
                    )
                    .selected(selected)
                    .group(
                        "Shared styles",
                        std::iter::once(Choice::new(String::new(), "Use cue style"))
                            .chain(
                                self.document
                                    .project
                                    .styles
                                    .keys()
                                    .map(|name| Choice::new(name.clone(), name.clone())),
                            )
                            .collect(),
                    ),
                )
            })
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
                    self.preview_tool == vector_preview::Tool::Split,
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
}
