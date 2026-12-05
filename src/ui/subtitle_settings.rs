use std::{path::Path, sync::Arc};

use gpui::{prelude::*, *};

use crate::model::formatting::{ColorMatrix, FontResource};

use super::{
    Editor, button, file_picker, icon_button,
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

impl Editor {
    pub(super) fn open_subtitle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_inline(false, window, cx);
        self.subtitle_settings_open = true;
        cx.notify();
    }

    pub(super) fn close_subtitle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.subtitle_settings_open = false;
        self.focus.focus(window);
        cx.notify();
    }

    pub(super) fn subtitle_settings_panel(&self, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let settings = &self.project.rendering;
        let target = cx.entity().downgrade();
        let size = settings
            .reference_size
            .unwrap_or([self.project.width, self.project.height]);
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
                    "Remove embedded font",
                    false,
                    true,
                    cx.listener(move |editor, _, _, cx| {
                        let fonts = &mut Arc::make_mut(&mut editor.project.rendering).fonts;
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
                    Arc::make_mut(&mut editor.project.rendering).title = title.trim().to_owned();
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
                    .child(value_field::label("Default wrapping", cx))
                    .child(
                        Selector::new(
                            "subtitle-default-wrapping",
                            "Automatic",
                            target.clone(),
                            |value, editor, _, cx| {
                                Arc::make_mut(&mut editor.project.rendering).wrapping = value;
                                editor.note_change(cx);
                            },
                        )
                        .group(
                            "",
                            std::iter::once(Choice::new(None, "Automatic"))
                                .chain(
                                    ["Smart top", "Word", "Manual", "Smart bottom"]
                                        .into_iter()
                                        .enumerate()
                                        .map(|(i, label)| Choice::new(Some(i as u8), label)),
                                )
                                .collect(),
                        )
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
                                Arc::make_mut(&mut editor.project.rendering).color_matrix = value;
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
                                Arc::make_mut(&mut editor.project.rendering)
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
                                "Embed a font",
                                false,
                                true,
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
        let custom = self.project.rendering.reference_size.is_some();
        let canvas = [self.project.width, self.project.height];
        let video = self
            .info
            .as_ref()
            .filter(|info| info.video)
            .map(|info| [info.width, info.height]);
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .when_some(video, |fields, [width, height]| {
                fields.child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .gap(px(8.0))
                        .child(value_field::label(format!("Video {width} × {height}"), cx))
                        .when(
                            self.project.cues.is_empty() && canvas != [width, height],
                            |row| {
                                row.child(button(
                                    "use-video-canvas",
                                    "Use video size",
                                    false,
                                    cx.listener(move |editor, _, _, cx| {
                                        if editor.project.cues.is_empty() {
                                            editor.project.width = width;
                                            editor.project.height = height;
                                            editor.note_change(cx);
                                        }
                                    }),
                                    cx,
                                ))
                            },
                        ),
                )
            })
            .child(dimensions(
                "Subtitle canvas",
                "subtitle-canvas",
                canvas,
                cx,
                |editor, axis, n| {
                    if axis == 0 {
                        editor.project.width = n;
                    } else {
                        editor.project.height = n;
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
                            Arc::make_mut(&mut editor.project.rendering).reference_size =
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
                        let size = Arc::make_mut(&mut editor.project.rendering)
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
                let project = editor.path.clone();
                let media = editor.project.media.clone();
                let task = cx.background_spawn(async move {
                    anyhow::ensure!(
                        std::fs::metadata(&path)?.len() <= 64 * 1024 * 1024,
                        "Font file exceeds 64 MiB"
                    );
                    let name = path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("Embedded font")
                        .to_owned();
                    let font = FontResource::new(name, std::fs::read(path)?);
                    anyhow::ensure!(
                        !font.families.is_empty(),
                        "The file has no readable font family"
                    );
                    Ok::<_, anyhow::Error>(font)
                });
                cx.spawn_in(window, async move |editor, cx| {
                    let result = task.await;
                    let _ = editor.update_in(cx, |editor, _, cx| {
                        if !editor.subtitle_settings_open
                            || editor.path != project
                            || editor.project.media != media
                        {
                            return;
                        }
                        match result {
                            Ok(font) => {
                                let fonts = Arc::make_mut(
                                    &mut Arc::make_mut(&mut editor.project.rendering).fonts,
                                );
                                if let Some(old) =
                                    fonts.iter_mut().find(|old| old.name == font.name)
                                {
                                    *old = font;
                                } else {
                                    fonts.push(font);
                                }
                                editor.note_change(cx);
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
                        "px",
                        0,
                        cx,
                        move |value, editor, _, cx| {
                            if !(1.0..=32768.0).contains(&value) {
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
