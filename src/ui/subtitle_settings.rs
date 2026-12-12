use std::{path::Path, sync::Arc};

use gpui::{prelude::*, *};

use crate::model::formatting::ColorMatrix;

use super::{
    Editor, IconLabel, button, file_picker, icon_button,
    selector::{Choice, Selector},
    theme::palette,
    value_field::{self, ValueField},
};

const MATRICES: [(ColorMatrix, &str); 9] = [
    (ColorMatrix::Identity, "RGB / no conversion"),
    (ColorMatrix::Bt601Limited, "BT.601 limited"),
    (ColorMatrix::Bt601Full, "BT.601 full"),
    (ColorMatrix::Bt709Limited, "BT.709 limited"),
    (ColorMatrix::Bt709Full, "BT.709 full"),
    (ColorMatrix::Smpte240mLimited, "SMPTE 240M limited"),
    (ColorMatrix::Smpte240mFull, "SMPTE 240M full"),
    (ColorMatrix::FccLimited, "FCC limited"),
    (ColorMatrix::FccFull, "FCC full"),
];

pub(super) fn border_choices() -> Vec<Choice<u8>> {
    use crate::model::Border::*;
    [
        (Outline, "Outline"),
        (Box, "Box"),
        (Background, "Background"),
    ]
    .into_iter()
    .map(|(value, label)| Choice::new(value.into(), label))
    .collect()
}

pub(super) fn wrapping_choices(default: &'static str) -> Vec<Choice<Option<u8>>> {
    use crate::model::Wrapping::*;
    std::iter::once(Choice::new(None, default))
        .chain(
            [
                (BalancedTop, "Balanced lines, longer at top"),
                (Word, "Wrap at words"),
                (Manual, "Manual line breaks only"),
                (BalancedBottom, "Balanced lines, longer at bottom"),
            ]
            .into_iter()
            .map(|(value, label)| Choice::new(Some(value.into()), label)),
        )
        .collect()
}

impl Editor {
    pub(super) fn open_subtitle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_inline(false, window, cx);
        self.close_karaoke();
        self.cue_tools.managing_styles = false;
        self.cue_tools.editing_from = None;
        self.subtitle_settings_scroll.set_offset(Point::default());
        self.subtitle_settings_open = true;
        cx.notify();
    }

    pub(super) fn close_subtitle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_font_picker_open(false, window, cx);
        self.subtitle_settings_open = false;
        self.cue_tools.editing_from = None;
        self.sync_inspector(self.playback.time, true, window, cx);
        self.focus.focus(window);
        cx.notify();
    }

    pub(super) fn subtitle_settings_panel(&self, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let settings = &self.document.project.rendering;
        let target = cx.entity().downgrade();
        let size = settings
            .reference_size
            .unwrap_or([self.document.project.width, self.document.project.height]);
        let resolution = self.resolution_fields(size, cx);
        let font_rows = settings.fonts.iter().map(|font| {
            let name = font.name.clone();
            div()
                .flex()
                .gap(px(8.0))
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(div().truncate().child(if font.families.is_empty() {
                            font.name.clone()
                        } else {
                            font.families.join(", ")
                        }))
                        .when(!font.families.is_empty(), |row| {
                            row.child(
                                div()
                                    .truncate()
                                    .text_size(px(11.0))
                                    .text_color(rgb(p.muted))
                                    .child(font.name.clone()),
                            )
                        }),
                )
                .child(icon_button(
                    "remove-embedded-font",
                    "trash",
                    IconLabel::None,
                    false,
                    cx.listener(move |editor, _, _, cx| {
                        let fonts =
                            &mut Arc::make_mut(&mut editor.document.project.rendering).fonts;
                        Arc::make_mut(fonts).retain(|font| font.name != name);
                        editor.note_change(cx);
                    }),
                    cx,
                ))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(ValueField::text(
                "subtitle-document-title",
                "Title",
                settings.title.clone(),
                cx,
                |title, editor, _, cx| {
                    Arc::make_mut(&mut editor.document.project.rendering).title =
                        title.trim().to_owned();
                    editor.note_change(cx);
                    true
                },
            ))
            .child(resolution)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(value_field::label("Default line wrapping", cx))
                    .child(
                        Selector::new(
                            "subtitle-default-wrapping",
                            "App default (wrap at words)",
                            target.clone(),
                            |value, editor, _, cx| {
                                Arc::make_mut(&mut editor.document.project.rendering).wrapping =
                                    value;
                                editor.note_change(cx);
                            },
                        )
                        .group("", wrapping_choices("App default (wrap at words)"))
                        .selected(Some(settings.wrapping)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(value_field::label("Color matrix", cx))
                    .child(
                        Selector::new(
                            "subtitle-color-matrix",
                            "Unspecified",
                            target.clone(),
                            |value, editor, _, cx| {
                                Arc::make_mut(&mut editor.document.project.rendering)
                                    .color_matrix = value;
                                editor.note_change(cx);
                            },
                        )
                        .group(
                            "",
                            std::iter::once(Choice::new(None, "Unspecified"))
                                .chain(
                                    MATRICES
                                        .map(|(matrix, label)| Choice::new(Some(matrix), label)),
                                )
                                .collect(),
                        )
                        .selected(Some(settings.color_matrix)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(value_field::label("Outline and shadow scaling", cx))
                    .child(
                        Selector::new(
                            "subtitle-outline-scaling",
                            "Default",
                            target,
                            |value, editor, _, cx| {
                                Arc::make_mut(&mut editor.document.project.rendering)
                                    .scale_outline_and_shadow = value;
                                editor.note_change(cx);
                            },
                        )
                        .group(
                            "",
                            vec![
                                Choice::new(None, "Default"),
                                Choice::new(Some(true), "Scale with subtitles"),
                                Choice::new(Some(false), "Keep video pixel size"),
                            ],
                        )
                        .selected(Some(settings.scale_outline_and_shadow)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .border_t_1()
                    .border_color(rgb(p.line))
                    .pt(px(10.0))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Embedded fonts"),
                            )
                            .child(icon_button(
                                "add-embedded-font",
                                "plus",
                                IconLabel::None,
                                false,
                                cx.listener(|editor, _, window, cx| {
                                    editor.add_project_font(window, cx)
                                }),
                                cx,
                            )),
                    )
                    .when(settings.fonts.is_empty(), |fonts| {
                        fonts.child(value_field::label("No fonts embedded", cx))
                    })
                    .children(font_rows),
            )
    }

    fn resolution_fields(&self, size: [u32; 2], cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let custom = self.document.project.rendering.reference_size.is_some();
        let canvas = self.document.project.canvas_size();
        if self.document.project.canvas_from_video {
            let [width, height] = canvas;
            return value_field::label(format!("Video canvas · {width} × {height}"), cx);
        }
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(dimensions(
                "Subtitle canvas",
                "subtitle-canvas",
                canvas,
                cx,
                |editor, axis, n| {
                    if axis == 0 {
                        editor.document.project.width = n;
                    } else {
                        editor.document.project.height = n;
                    }
                },
            ))
            .child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(rgb(p.muted))
                            .child("Reference resolution"),
                    )
                    .child(button(
                        "custom-layout-resolution",
                        if custom { "Custom" } else { "Use canvas" },
                        custom,
                        cx.listener(move |editor, _, _, cx| {
                            Arc::make_mut(&mut editor.document.project.rendering).reference_size =
                                (!custom).then_some(canvas);
                            editor.note_change(cx);
                        }),
                        cx,
                    )),
            )
            .when(custom, |fields| {
                fields.child(dimensions(
                    "Reference size",
                    "subtitle-reference",
                    size,
                    cx,
                    move |editor, axis, n| {
                        let size = Arc::make_mut(&mut editor.document.project.rendering)
                            .reference_size
                            .get_or_insert(size);
                        size[axis] = n;
                    },
                ))
            })
    }

    fn add_project_font(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_file(
            file_picker::Request {
                title: "Embed a subtitle font",
                directory: self
                    .session
                    .directory()
                    .unwrap_or_else(|| Path::new("."))
                    .to_owned(),
                filter: file_picker::Filter::Fonts,
                output: None,
            },
            window,
            cx,
            |editor, path, window, cx| {
                let Some(path) = path else { return };
                let project = editor.document.path.clone();
                let media = editor.document.project.media.clone();
                let task =
                    cx.background_spawn(async move { super::inspector_font::read_font(&path) });
                cx.spawn_in(window, async move |editor, cx| {
                    let result = task.await;
                    let _ = editor.update_in(cx, |editor, _, cx| {
                        if !editor.subtitle_settings_open
                            || editor.document.path != project
                            || editor.document.project.media != media
                        {
                            return;
                        }
                        match result {
                            Ok(font) => {
                                if editor.document.project.embed_font(font) {
                                    editor.note_change(cx);
                                }
                            }
                            Err(error) => {
                                editor.report(format!("Could not embed font. {error:#}"), cx)
                            }
                        }
                    });
                })
                .detach();
            },
        );
    }
}

fn dimensions(
    title: &'static str,
    id: &'static str,
    size: [u32; 2],
    cx: &Context<Editor>,
    apply: impl Fn(&mut Editor, usize, u32) + Copy + 'static,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
        .child(
            value_field::row().children(["Width", "Height"].into_iter().enumerate().map(
                |(axis, name)| {
                    ValueField::number(
                        format!("{id}-{axis}"),
                        name,
                        f64::from(size[axis]),
                        super::number_input::NumberFormat::fixed("px", 0, 1.),
                        cx,
                        move |value, editor, _, cx| {
                            if editor.document.project.canvas_from_video
                                || !(1.0..=32768.0).contains(&value)
                            {
                                return false;
                            }
                            apply(editor, axis, value as u32);
                            editor.note_change(cx);
                            true
                        },
                    )
                },
            )),
        )
}
