use gpui::{prelude::*, *};
use gpui_component::Disableable;
use gpui_component::button::Button;

use crate::formats::ass::drawing as ass_drawing;
use crate::model::{Cue, Property, formatting::Change};
use crate::ui::selector::Selector;
use crate::ui::theme::palette;
use crate::ui::{
    Editor, IconLabel, button, icon_button, subtitle_settings, value_field, vector_preview,
};

use super::{
    Details, Field, choice_button, choice_row, cue_alignment, field_label, labeled_input, section,
    section_break,
};

impl Editor {
    pub(super) fn order_control(&self, cue: &Cue, cx: &mut Context<Self>) -> Div {
        let id = cue.id;
        value_field::row()
            .items_end()
            .child(value_field::ValueField::number(
                format!("composite-{id}"),
                "Draw order",
                f64::from(cue.render_layer()),
                "",
                0,
                cx,
                move |n, editor, _, cx| {
                    let Some(cue) = editor.cue_mut().filter(|c| c.id == id) else {
                        return false;
                    };
                    cue.compositing_order = (cue.layer != n as i32).then_some(n as i32);
                    editor.note_change(cx);
                    true
                },
            ))
            .child(button(
                "use-layer-order",
                "Follow layer",
                cue.compositing_order.is_none(),
                cx.listener(move |editor, _, _, cx| {
                    if let Some(cue) = editor.cue_mut().filter(|c| c.id == id) {
                        cue.compositing_order = None;
                        editor.note_change(cx);
                    }
                }),
                cx,
            ))
    }

    pub(super) fn margin_controls(&self, cue: &Cue, cx: &mut Context<Self>) -> Div {
        let canvas = f64::from(self.document.project.width);
        let margin = (1.0 - cue.sample(Property::Width, self.playback.time)) * canvas * 0.5;
        let current = cue.layout.margins.unwrap_or([margin, margin, 0.0]);
        let id = cue.id;
        section("Margins", palette(cx)).child(
            value_field::row().children(["Left", "Right", "Vertical"].into_iter().enumerate().map(
                |(index, title)| {
                    value_field::ValueField::number(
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
                                cue.set_value(
                                    Property::Width,
                                    time,
                                    (canvas - margins[0] - margins[1]) / canvas,
                                );
                            }
                            editor.note_change(cx);
                            true
                        },
                    )
                },
            )),
        )
    }

    pub(super) fn edit_path_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let editing = self.preview_tool == vector_preview::Tool::EditPath;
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

    pub(in crate::ui) fn path_key_at_frame(&self, time: f64) -> Option<usize> {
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

    pub(in crate::ui) fn path_edit_time(&self) -> f64 {
        self.cue()
            .and_then(|cue| {
                let index = self.path_key_at_frame(self.playback.time)?;
                Some(cue.start + cue.shape.as_ref()?.keys[index].at)
            })
            .unwrap_or(self.playback.time)
    }

    pub(in crate::ui) fn toggle_path_key_at(&mut self, time: f64, cx: &mut Context<Self>) {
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

    pub(super) fn path_key_controls(&self, cx: &mut Context<Self>) -> Div {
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
                        editor.sync_inspector(editor.playback.time, true, window, cx);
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
        let time = self.playback.time;
        if let Some(cue) = self.cue_mut() {
            if reset {
                cue.reset_placement();
            } else {
                if crate::formats::automatic_placement(cue) {
                    cue.layout.automatic_placement = Some(false);
                }
                cue.center_in_frame(time);
            }
            self.key = None;
            self.graph_range = None;
            self.note_change(cx);
            self.sync_inspector(self.playback.time, true, window, cx);
        }
    }

    fn layout_handle_button(&self, clip: bool, cx: &Context<Self>) -> Button {
        let active = if clip {
            Property::CLIP.contains(&self.property)
        } else {
            matches!(self.property, Property::OriginX | Property::OriginY)
        };
        let (id, label, property) = if clip {
            (
                "rectangle-handles",
                "Edit rectangle on canvas",
                Property::ClipLeft,
            )
        } else {
            (
                "origin-handle",
                "Edit rotation origin on canvas",
                Property::OriginX,
            )
        };
        button(
            id,
            if active { "Finish canvas edit" } else { label },
            active,
            cx.listener(move |editor, _, window, cx| {
                if let Some(start) = editor
                    .cue()
                    .filter(|c| !c.contains(editor.playback.time))
                    .map(|c| c.start)
                {
                    editor.seek(start, window, cx);
                }
                editor.choose_preview_tool(vector_preview::Tool::Select, window, cx);
                editor.clear_key_selection();
                editor.choose_property(if active { Property::X } else { property }, cx);
            }),
            cx,
        )
    }

    fn position_key_button(&self, id: u64, cx: &Context<Self>) -> impl IntoElement + use<> {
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
                editor.clear_key_selection();
                let missing =
                    [Property::X, Property::Y].map(|p| editor.key_at_frame(p, time).is_none());
                if let Some(cue) = editor.cue_mut()
                    && missing.contains(&true)
                {
                    cue.layout.automatic_placement = Some(false);
                    for (p, add) in [Property::X, Property::Y].into_iter().zip(missing) {
                        if add {
                            cue.key_property(p, time);
                        }
                    }
                    editor.note_change(cx);
                }
                editor.choose_property(Property::X, cx);
                editor.focus.focus(window);
            }),
            cx,
        )
        .tooltip("Double-click the path to add a key · Shift-drag to mirror handles")
    }

    pub(super) fn placement_controls(&self, cue: &Cue, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let vector = ass_drawing::is_drawing(cue);
        let alignment = cue_alignment(cue);
        let horizontal = (alignment / 3) * 3;
        let vertical = alignment % 3;
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(super::section_title("Placement", p))
                    .child(self.position_key_button(cue.id, cx)),
            )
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
                                editor.sync_inspector(editor.playback.time, true, window, cx);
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
                        .child(self.layout_handle_button(false, cx))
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
                                .group("", subtitle_settings::wrapping_choices("Project default"))
                                .selected(Some(
                                    (!cue.layout.wrap_from_project).then_some(cue.layout.wrap),
                                )),
                            )
                        })
                },
            ))
    }

    fn draw_mask(
        &mut self,
        operation: Option<crate::model::vector::MaskOperation>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(start) = self
            .cue()
            .filter(|cue| !cue.contains(self.playback.time))
            .map(|cue| cue.start)
        {
            self.seek(start, window, cx);
        }
        self.choose_preview_tool(vector_preview::Tool::Mask(operation), window, cx);
    }

    pub(super) fn clipping_controls(&self, cue: &Cue, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let vector = ass_drawing::clip_inverse(cue);
        section_break(p).child(self.details(Details::Clipping, "Clipping", cx, |cx| {
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .when(vector.is_none(), |controls| {
                    controls
                        .child(self.layout_handle_button(true, cx))
                        .child(self.properties(cue, Property::CLIP, cx))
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
                            self.preview_tool == vector_preview::Tool::Mask(None),
                            cx.listener(|this, _, window, cx| this.draw_mask(None, window, cx)),
                            cx,
                        )),
                )
                .when_some(cue.masks().next(), |controls, base| {
                    let id = cue.id;
                    let active = match self.preview_tool {
                        vector_preview::Tool::Mask(operation) => operation,
                        _ => None,
                    };
                    controls.child(
                        value_field::row()
                            .items_end()
                            .child(value_field::ValueField::number(
                                format!("mask-feather-{id}"),
                                "Feather",
                                base.feather,
                                "px",
                                1,
                                cx,
                                move |n, editor, _, cx| {
                                    if !n.is_finite() || n < 0. {
                                        return false;
                                    }
                                    let Some(mask) = editor
                                        .cue_mut()
                                        .filter(|cue| cue.id == id)
                                        .and_then(|cue| cue.masks_mut().next())
                                    else {
                                        return false;
                                    };
                                    mask.feather = n;
                                    editor.note_change(cx);
                                    true
                                },
                            ))
                            .child(
                                Selector::new(
                                    "combine-mask",
                                    "Combine…",
                                    cx.entity().downgrade(),
                                    |operation, editor, window, cx| {
                                        editor.draw_mask(Some(operation), window, cx);
                                    },
                                )
                                .width(px(152.))
                                .menu_width(px(196.))
                                .group("Draw a new mask", crate::ui::formatting::mask_operations())
                                .selected(active),
                            ),
                    )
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
                                    this.clear_key_selection();
                                    this.choose_property(Property::X, cx);
                                    this.note_change(cx);
                                }
                            }),
                            cx,
                        )),
                )
                .children(
                    self.formatting_section(cue, crate::ui::formatting::Section::Masks, cx)
                        .map(|paths| div().id("mask-paths").child(paths)),
                )
        }))
    }

    pub(super) fn alignment_buttons(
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
}
