use crate::model::{Property, Value, track_tools::CueStyle};
use crate::ui::{
    Editor, button, formatting,
    selector::{Choice, Selector},
    value_field::{self, ValueField},
};
use gpui::{prelude::*, *};

impl Editor {
    pub(in crate::ui) fn managed_style_name(&self) -> Option<&str> {
        if !self.subtitle_settings_open || !self.cue_tools.managing_styles {
            return None;
        }
        let styles = &self.document.project.styles;
        self.cue_tools
            .managed_style
            .as_ref()
            .filter(|name| styles.contains_key(*name))
            .or_else(|| styles.keys().next())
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

    pub(super) fn style_editor(&self, name: &str, style: &CueStyle, cx: &mut Context<Self>) -> Div {
        use Property::*;
        let value = |p: Property| style.value(p).unwrap_or_else(|| p.default_value());
        let family = self.inspector.font.view(&style.font, px(28.), cx);
        let field = |p: Property| {
            let name = name.to_owned();
            let (scale, unit) = if p.is_percent() {
                (100., "%")
            } else if p == RotationZ {
                (1., "°")
            } else {
                (1., "px")
            };
            ValueField::number(
                format!("style-{name}-{p:?}"),
                p.label(),
                value(p).scalar() * scale,
                unit,
                2,
                cx,
                move |v, editor, _, cx| {
                    let v = v / scale;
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
        let numeric_rows = [
            [Size, Spacing],
            [Outline, Opacity],
            [OutlineX, OutlineY],
            [ShadowX, ShadowY],
            [ScaleX, ScaleY],
            [Blur, EdgeBlur],
        ];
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
            .child(family)
            .child(
                value_field::row().children(
                    ["Bold", "Italic", "Underline", "Strike"]
                        .into_iter()
                        .enumerate()
                        .map(|(i, label)| {
                            let name = name.to_owned();
                            button(
                                [
                                    "shared-bold",
                                    "shared-italic",
                                    "shared-underline",
                                    "shared-strike",
                                ][i],
                                label,
                                style.emphasis[i],
                                cx.listener(move |editor, _, _, cx| {
                                    editor.edit_shared_style(
                                        &name,
                                        |s| s.emphasis[i] = !s.emphasis[i],
                                        cx,
                                    );
                                }),
                                cx,
                            )
                        }),
                ),
            )
            .children(numeric_rows.map(|pair| value_field::row().children(pair.map(field))))
            .child(
                value_field::row().child(field(RotationZ)).child(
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
                            .group(
                                "Border",
                                vec![
                                    Choice::new(1, "Outline"),
                                    Choice::new(3, "Box"),
                                    Choice::new(4, "Background"),
                                ],
                            )
                            .selected(Some(style.border_style)),
                        ),
                ),
            )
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
                            .child(formatting::style_color(name, color, value(color).rgb(), cx)),
                    )
                    .child(field(alpha))
            }))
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
                        "Bottom left",
                        "Bottom",
                        "Bottom right",
                        "Left",
                        "Center",
                        "Right",
                        "Top left",
                        "Top",
                        "Top right",
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(i, label)| Choice::new(i as u8 + 1, label))
                    .collect(),
                )
                .selected(Some(style.alignment)),
            )
            .child(
                value_field::row().children(
                    ["Left", "Right", "Vertical"]
                        .into_iter()
                        .enumerate()
                        .map(|(i, label)| {
                            let name = name.to_owned();
                            ValueField::number(
                                format!("shared-margin-{name}-{i}"),
                                label,
                                style.margins.unwrap_or_default()[i],
                                "px",
                                1,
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
                        }),
                ),
            )
            .child(button(
                "auto-style-margins",
                "Automatic margins",
                style.margins.is_none(),
                cx.listener(move |editor, _, _, cx| {
                    editor.edit_shared_style(&clear, |s| s.margins = None, cx);
                }),
                cx,
            ))
    }
}
