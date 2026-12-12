use crate::model::{Alignment, Property, Value, track_tools::CueStyle};
use crate::ui::{
    Editor,
    controls::form_button,
    formatting,
    number_input::Length,
    selector::{Choice, Selector},
    theme::palette,
    value_field::{self, ValueField},
};
use gpui::{prelude::*, *};
use gpui_component::{Selectable, Sizable, button::Button};

impl Editor {
    pub(in crate::ui) fn managed_style_name(&self) -> Option<&str> {
        if !self.subtitle_settings_open || self.cue_tools.editing_from.is_none() {
            return None;
        }
        let styles = &self.document.project.styles;
        self.cue_tools
            .managed_style
            .as_ref()
            .filter(|name| styles.contains_key(*name))
            .map(String::as_str)
    }

    pub(in crate::ui) fn edit_shared_style(
        &mut self,
        name: &str,
        edit: impl FnOnce(&mut CueStyle),
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.document.project.edit_style(name, edit) {
            return false;
        }
        self.note_change(cx);
        true
    }

    pub(in crate::ui) fn style_editor(
        &self,
        name: &str,
        style: &CueStyle,
        cx: &mut Context<Self>,
    ) -> Div {
        use Property::*;
        let value = |p: Property| style.value(p).unwrap_or_else(|| p.default_value());
        let family = self.inspector.font.view(&style.font, px(28.), cx);
        let field = |p: Property| {
            let name = name.to_owned();
            ValueField::number(
                format!("style-{name}-{p:?}"),
                p.label(),
                value(p).scalar(),
                self.frame_units().property(p),
                cx,
                move |v, editor, _, cx| {
                    if p.clamp(v) != v {
                        return false;
                    }
                    editor.edit_shared_style(
                        &name,
                        |style| style.set_value(p, Value::Scalar(v)),
                        cx,
                    )
                },
            )
        };
        let alignment_name = name.to_owned();
        let border_name = name.to_owned();
        let clear = name.to_owned();
        let p = palette(cx);
        let group = |title: &'static str, glyph: &str| {
            div()
                .flex()
                .flex_col()
                .gap(px(9.))
                .p(px(12.))
                .bg(rgb(p.base))
                .border_1()
                .border_color(rgb(p.line))
                .rounded(px(9.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(
                            crate::ui::icon(glyph)
                                .small()
                                .text_color(rgb(p.accent_text())),
                        )
                        .child(title),
                )
        };
        let pair = |a, b| value_field::row().child(field(a)).child(field(b));
        let colors = [
            (FillColor, FillOpacity),
            (StrokeColor, StrokeOpacity),
            (SecondaryColor, SecondaryOpacity),
            (ShadowColor, ShadowOpacity),
        ];
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .p(px(12.))
                    .rounded(px(9.))
                    .bg(rgb(p.field))
                    .child(value_field::label("Style name", cx))
                    .child(self.style_name_row(Some(name.to_owned()), cx))
                    .child(value_field::label(
                        format!(
                            "Changes apply live to {} linked cues",
                            self.document
                                .project
                                .style_usage()
                                .get(&name.to_owned())
                                .copied()
                                .unwrap_or_default()
                        ),
                        cx,
                    )),
            )
            .child(
                group("Typography", "typography")
                    .child(family)
                    .child(
                        value_field::row().children(
                            ["Bold", "Italic", "Underline", "Strike"]
                                .into_iter()
                                .enumerate()
                                .map(|(i, label)| {
                                    let name = name.to_owned();
                                    let glyph = ["bold", "italic", "underline", "strikethrough"][i];
                                    Button::new(glyph)
                                        .small()
                                        .outline()
                                        .flex_1()
                                        .icon(crate::ui::icon(glyph))
                                        .tooltip(label)
                                        .selected(style.emphasis[i])
                                        .on_click(cx.listener(move |editor, _, _, cx| {
                                            editor.edit_shared_style(
                                                &name,
                                                |s| s.emphasis[i] = !s.emphasis[i],
                                                cx,
                                            );
                                        }))
                                }),
                        ),
                    )
                    .child(pair(Size, Spacing)),
            )
            .child(
                group("Colors and opacity", "pipette")
                    .child(field(Opacity))
                    .children(colors.map(|(color, alpha)| {
                        value_field::row()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .child(value_field::label(color.label(), cx))
                                    .child(formatting::style_color(
                                        name,
                                        color,
                                        value(color).rgb(),
                                        cx,
                                    )),
                            )
                            .child(field(alpha))
                    })),
            )
            .child(
                group("Outline and shadow", "squares")
                    .child(
                        value_field::row().child(field(Outline)).child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(value_field::label("Border", cx))
                                .child(
                                    Selector::new(
                                        "shared-border",
                                        "Border",
                                        cx.entity().downgrade(),
                                        move |v, editor, _, cx| {
                                            editor.edit_shared_style(
                                                &border_name,
                                                |s| s.border_style = v,
                                                cx,
                                            );
                                        },
                                    )
                                    .group("Border", crate::ui::subtitle_settings::border_choices())
                                    .selected(Some(style.border_style)),
                                ),
                        ),
                    )
                    .child(pair(OutlineX, OutlineY))
                    .child(pair(ShadowX, ShadowY))
                    .child(pair(Blur, EdgeBlur)),
            )
            .child(
                group("Transform", "arrows-maximize")
                    .child(pair(ScaleX, ScaleY))
                    .child(field(RotationZ)),
            )
            .child(
                group("Alignment and margins", "align-center")
                    .child(value_field::label("Alignment", cx))
                    .child(
                        Selector::new(
                            "shared-alignment",
                            "Alignment",
                            cx.entity().downgrade(),
                            move |v, editor, _, cx| {
                                editor.edit_shared_style(&alignment_name, |s| s.alignment = v, cx);
                            },
                        )
                        .group(
                            "Alignment",
                            [
                                (Alignment::BottomLeft, "Bottom left"),
                                (Alignment::Bottom, "Bottom"),
                                (Alignment::BottomRight, "Bottom right"),
                                (Alignment::Left, "Left"),
                                (Alignment::Center, "Center"),
                                (Alignment::Right, "Right"),
                                (Alignment::TopLeft, "Top left"),
                                (Alignment::Top, "Top"),
                                (Alignment::TopRight, "Top right"),
                            ]
                            .into_iter()
                            .map(|(value, label)| Choice::new(u8::from(value), label))
                            .collect(),
                        )
                        .selected(Some(style.alignment)),
                    )
                    .child(
                        value_field::row().children(
                            ["Left", "Right", "Vertical"].into_iter().enumerate().map(
                                |(i, label)| {
                                    let name = name.to_owned();
                                    ValueField::number(
                                        format!("shared-margin-{name}-{i}"),
                                        label,
                                        style.margins.unwrap_or_default()[i],
                                        self.frame_units()
                                            .pixels(Length::Margin, usize::from(i == 2)),
                                        cx,
                                        move |v, editor, _, cx| {
                                            v >= 0.
                                                && editor.edit_shared_style(
                                                    &name,
                                                    |s| s.margins.get_or_insert([0.; 3])[i] = v,
                                                    cx,
                                                )
                                        },
                                    )
                                },
                            ),
                        ),
                    )
                    .child(
                        form_button("auto-style-margins", "focus-2", "Automatic margins")
                            .selected(style.margins.is_none())
                            .on_click(cx.listener(move |editor, _, _, cx| {
                                editor.edit_shared_style(&clear, |s| s.margins = None, cx);
                            })),
                    ),
            )
    }
}
