use crate::formats::{Format, PreparedExport};
use crate::ui::{Editor, Save, button, palette, unsaved};
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable,
    button::{Button, ButtonVariants},
};
use std::sync::Arc;

const PER_PAGE: usize = 8;
pub(in crate::ui) struct Review {
    file: PreparedExport,
    panels: Vec<Arc<RenderImage>>,
    filter: Option<bool>,
    page: usize,
    sampling: Option<u32>,
}

impl Review {
    pub(super) fn new(mut file: PreparedExport, sampling: Option<u32>) -> Self {
        let mut panels = Vec::new();
        if let Some(Ok(comparison)) = &mut file.comparison {
            for pixels in &mut comparison.panels {
                let (w, h) = comparison.size;
                if let Some(image) = image::RgbaImage::from_raw(w, h, std::mem::take(pixels)) {
                    panels.push(Arc::new(RenderImage::new(vec![image::Frame::new(image)])));
                }
            }
        }
        Self {
            file,
            panels,
            filter: None,
            page: 0,
            sampling,
        }
    }
    pub(super) fn close(self, window: &mut Window) -> PreparedExport {
        for image in self.panels {
            let _ = window.drop_image(image);
        }
        self.file
    }

    fn comparison(&self, cx: &App) -> Div {
        let p = palette(cx);
        let mut panel = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .text_xs()
            .text_color(rgb(p.muted));
        match &self.file.comparison {
            None => panel,
            Some(Err(error)) => panel.child(format!("Comparison unavailable · {error}")),
            Some(Ok(sample)) => {
                panel = panel.child(
                    div().flex().gap(px(6.)).children(
                        ["Original", "Export", "Difference"]
                            .into_iter()
                            .zip(&self.panels)
                            .map(|(title, image)| {
                                let image = image.clone();
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .child(title)
                                    .child(
                                        div().w_full().h(px(104.)).bg(rgb(0x191919)).child(
                                            canvas(
                                                |_, _, _| {},
                                                move |bounds, _, window, _| {
                                                    let (w, h) = (
                                                        image.size(0).width.0 as f32,
                                                        image.size(0).height.0 as f32,
                                                    );
                                                    let scale = (f32::from(bounds.size.width) / w)
                                                        .min(f32::from(bounds.size.height) / h);
                                                    let size = size(px(w * scale), px(h * scale));
                                                    let at = bounds.center()
                                                        - point(size.width / 2., size.height / 2.);
                                                    let _ = window.paint_image(
                                                        Bounds::new(at, size),
                                                        Corners::default(),
                                                        image.clone(),
                                                        0,
                                                        false,
                                                    );
                                                },
                                            )
                                            .size_full(),
                                        ),
                                    )
                            }),
                    ),
                );
                panel.child(sample.caption.clone())
            }
        }
    }

    fn diagnostics(&self, cx: &mut Context<Editor>) -> Div {
        let p = palette(cx);
        let matches = || {
            self.file
                .details
                .iter()
                .filter(|d| self.filter.is_none_or(|f| f == d.warning))
        };
        let count = matches().count();
        let pages = count.div_ceil(PER_PAGE).max(1);
        let page = self.page.min(pages - 1);
        let filters = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .flex_wrap()
            .children(
                [
                    ("all-details", "All", None),
                    ("warn-details", "Warnings", Some(true)),
                    ("info-details", "Info", Some(false)),
                ]
                .map(|(id, label, filter)| {
                    button(
                        id,
                        label,
                        self.filter == filter,
                        cx.listener(move |editor, _, _, cx| {
                            if let Some(r) = &mut editor.export_review {
                                r.filter = filter;
                                r.page = 0;
                                cx.notify();
                            }
                        }),
                        cx,
                    )
                }),
            )
            .child(
                div()
                    .ml_auto()
                    .text_xs()
                    .child(format!("{count} items · {} / {pages}", page + 1)),
            )
            .children(
                [("prev-detail", "Previous", -1), ("next-detail", "Next", 1)].map(
                    |(id, label, delta)| {
                        button(
                            id,
                            label,
                            false,
                            cx.listener(move |editor, _, _, cx| {
                                if let Some(r) = &mut editor.export_review {
                                    r.page = page.saturating_add_signed(delta);
                                    cx.notify();
                                }
                            }),
                            cx,
                        )
                        .disabled((delta < 0 && page == 0) || (delta > 0 && page + 1 >= pages))
                    },
                ),
            );
        div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(filters)
            .child(
                div()
                    .id(("export-details", page))
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .max_h(px(138.))
                    .overflow_y_scroll()
                    .children(
                        matches()
                            .skip(page * PER_PAGE)
                            .take(PER_PAGE)
                            .enumerate()
                            .map(|(i, d)| {
                                div()
                                    .id(("diagnostic", i))
                                    .flex_none()
                                    .text_color(rgb(if d.warning { p.playhead } else { p.muted }))
                                    .line_height(px(18.))
                                    .child(d.message.clone())
                                    .when_some(d.cue, |row, id| {
                                        row.cursor_pointer()
                                            .hover(|row| row.bg(rgb(p.line)))
                                            .on_click(cx.listener(move |editor, _, window, cx| {
                                                editor.finish_export(false, window, cx);
                                                editor.select(id, true, window, cx);
                                                editor.focus.focus(window);
                                            }))
                                    })
                            }),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(p.muted))
                    .child("Click a cue to cancel export and inspect it."),
            )
    }
}

impl Editor {
    pub(in crate::ui) fn export_review_dialog(
        &self,
        review: &Review,
        corners: Corners<Pixels>,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = palette(cx);
        let name = review
            .file
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        unsaved::modal_backdrop(corners).child(
            unsaved::modal_panel(660., cx)
                .id("export-review")
                .track_focus(&self.unsaved_focus)
                .tab_group()
                .gap(px(12.))
                .child(
                    div()
                        .text_size(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate()
                        .child(format!("Export {name}")),
                )
                .child(
                    div()
                        .text_color(rgb(p.text))
                        .child(review.file.summary.clone()),
                )
                .when(
                    matches!(review.file.format, Format::Ass | Format::Ssa),
                    |panel| {
                        panel.child(
                            div()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap(px(4.))
                                .child("Sampling")
                                .children(
                                    [
                                        ("fps-video", "Source", None),
                                        ("fps-draft", "Draft 12", Some(12)),
                                        ("fps-24", "24", Some(24)),
                                        ("fps-30", "30", Some(30)),
                                        ("fps-60", "60", Some(60)),
                                        ("fps-max", "Fine 100 fps", Some(100)),
                                    ]
                                    .map(
                                        |(id, label, rate)| {
                                            button(
                                                id,
                                                label,
                                                review.sampling == rate,
                                                cx.listener(move |editor, _, window, cx| {
                                                    if let Some(r) = editor.export_review.take() {
                                                        let file = r.close(window);
                                                        editor.prepare_file(
                                                            file.path.clone(),
                                                            Save::Export(file.format),
                                                            rate,
                                                            None,
                                                            window,
                                                            cx,
                                                        );
                                                    }
                                                }),
                                                cx,
                                            )
                                            .disabled(review.sampling == rate)
                                        },
                                    ),
                                ),
                        )
                    },
                )
                .child(review.comparison(cx))
                .when(!review.file.details.is_empty(), |panel| {
                    panel.child(review.diagnostics(cx))
                })
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            Button::new("cancel-export")
                                .label("Cancel")
                                .ghost()
                                .on_click(cx.listener(|editor, _, window, cx| {
                                    editor.finish_export(false, window, cx)
                                })),
                        )
                        .child(
                            Button::new("confirm-export")
                                .label("Export")
                                .primary()
                                .on_click(cx.listener(|editor, _, window, cx| {
                                    editor.finish_export(true, window, cx)
                                })),
                        ),
                ),
        )
    }
}
