use gpui::{prelude::*, *};
use gpui_component::button::Button;
use gpui_component::input::SelectAll;
use gpui_component::{Disableable, Sizable};

use crate::formats::ass::drawing as ass_drawing;
use crate::model::Cue;
use crate::model::inline::Emphasis;
use crate::ui::selector::{Choice, Selector, SelectorTrigger};
use crate::ui::theme::{Palette, palette, radii};
use crate::ui::{Editor, button_base, button_label, icon};

use super::{Field, cue_alignment};

const TOOLBAR_CONTROL_HEIGHT: Pixels = px(26.0);

fn toolbar_choice_button(glyph: &'static str, active: bool, cx: &App) -> Button {
    let p = palette(cx);
    let foreground = if active { p.accent_text() } else { p.text };
    button_base(glyph, active, p, foreground, cx)
        .size(TOOLBAR_CONTROL_HEIGHT)
        .icon(icon(glyph).text_color(rgb(foreground)))
}

impl Editor {
    pub(in crate::ui) fn text_toolbar(&self, cx: &mut Context<Self>) -> Div {
        let cue = self
            .cue()
            .filter(|cue| !ass_drawing::is_drawing(cue) && !self.subtitle_settings_open);
        let enabled = cue.is_some();
        let p = palette(cx);
        let emphasis =
            |style: Emphasis, active, field: fn(&mut Cue) -> &mut bool, cx: &mut Context<Self>| {
                let active = cue
                    .and_then(|cue| {
                        self.inspector
                            .selected_text(cue)
                            .map(|selection| style.active(self.text_run(cue, selection.start)))
                    })
                    .unwrap_or(active);
                toolbar_choice_button(style.name(), active, cx)
                    .disabled(!enabled)
                    .when(!enabled, |button| button.opacity(0.55))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.has_selected_text() {
                            this.toggle_selected_emphasis(style, cx);
                        } else if matches!(style, Emphasis::Bold)
                            && let Some(cue) = this.cue().filter(|cue| !cue.text.is_empty())
                        {
                            let weight = if Emphasis::Bold.active(this.text_run(cue, 0)) {
                                400
                            } else {
                                700
                            };
                            this.set_font_weight(cue.id, weight, cx);
                        } else if let Some(cue) = this.cue_mut() {
                            let enabled = !*field(cue);
                            let ids = this.selected_cue_ids();
                            for cue in &mut this.document.project.cues {
                                if ids.contains(&cue.id) && cue.shape.is_none() {
                                    *field(cue) = enabled;
                                    cue.style_overrides.emphasis[style as usize] =
                                        cue.style.is_some();
                                }
                            }
                            this.note_change(cx);
                        }
                    }))
            };
        let weight = cue.map(|cue| {
            let at = self
                .inspector
                .selected_text(cue)
                .map_or(0, |range| range.start);
            self.text_run(cue, at).font_weight()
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
            .rounded(radii(cx).control)
            .occlude()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .child(
                group()
                    .child(
                        slot(164.0)
                            .children(cue.map(|cue| {
                                self.inspector.font.view(
                                    self.font_family(cue),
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
}
