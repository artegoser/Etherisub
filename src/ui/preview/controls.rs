use gpui::{prelude::*, *};
use gpui_component::Sizable;

use crate::model::vector::Kind;
use crate::ui::scrolling::ScrollThumb;
use crate::ui::theme::{palette, radii};
use crate::ui::vector_preview::Tool;
use crate::ui::{Editor, IconLabel, MONO, icon_button};

use super::{Camera, ZOOM_STEP};

impl Editor {
    pub(super) fn preview_toolbar(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = palette(cx);
        let padding = px(6.0);
        let scroll = window.use_state(cx, |_, _| (ScrollHandle::default(), ScrollThumb::default()));
        let button = |tool, id, icon, label, cx: &mut Context<Self>| {
            icon_button(
                id,
                icon,
                label,
                self.preview_tool == tool,
                cx.listener(move |editor, _, window, cx| {
                    editor.choose_preview_tool(tool, window, cx)
                }),
                cx,
            )
            .with_size(px(28.0))
        };
        let tools = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(2.0))
            .py(px(6.0))
            .px(padding)
            .child(button(
                Tool::Select,
                "preview-select",
                "pointer",
                IconLabel::Hint("Select and edit (V)"),
                cx,
            ))
            .child(button(
                Tool::Pan,
                "preview-pan",
                "arrows-move",
                IconLabel::Hint("Pan (H or middle-drag)"),
                cx,
            ))
            .child(button(
                Tool::Text,
                "preview-text",
                "typography",
                IconLabel::Hint("Place text (T)"),
                cx,
            ))
            .child(button(
                Tool::Split,
                "preview-split",
                "scissors",
                IconLabel::Hint("Split subtitle (X)"),
                cx,
            ))
            .child(div().h(px(1.0)).w(px(22.0)).flex_none().bg(rgb(p.line)))
            .child(button(
                Tool::Draw(Kind::Rectangle),
                "preview-rectangle",
                "square",
                IconLabel::None,
                cx,
            ))
            .child(button(
                Tool::Draw(Kind::Ellipse),
                "preview-ellipse",
                "ellipse",
                IconLabel::None,
                cx,
            ))
            .child(button(
                Tool::Draw(Kind::Triangle),
                "preview-triangle",
                "triangle",
                IconLabel::None,
                cx,
            ))
            .child(button(
                Tool::Draw(Kind::Polygon),
                "preview-polygon",
                "polygon",
                IconLabel::None,
                cx,
            ));

        let (scroll, thumb) = scroll.read(cx);
        div()
            .id("preview-tools")
            .relative()
            .flex()
            .flex_col()
            .w_full()
            .max_h_full()
            .occlude()
            .bg(rgb(p.panel))
            .rounded(radii(cx).control)
            .border_1()
            .border_color(rgb(p.line))
            .child(
                div()
                    .id("preview-tool-list")
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(scroll)
                    .child(tools),
            )
            .child(
                thumb
                    .vertical(scroll.clone(), cx.entity_id(), |_| {})
                    .w(padding),
            )
    }

    pub(super) fn preview_controls(&self, cx: &mut Context<Self>) -> Div {
        let p = palette(cx);
        let padding = px(3.0);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(3.0))
            .p(padding)
            .border_1()
            .border_color(rgb(p.line))
            .rounded(radii(cx).containing(padding + px(1.0)))
            .bg(rgb(p.panel))
            .occlude()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .when(self.can_edit_mask(), |bar| {
                bar.child(self.mask_edit_button("preview-edit-mask", cx))
                    .child(div().h(px(16.0)).w(px(1.0)).flex_none().bg(rgb(p.line)))
            })
            .child(icon_button(
                "preview-zoom-out",
                "zoom-out",
                IconLabel::None,
                false,
                cx.listener(|this, _, _, cx| {
                    this.zoom_preview(ZOOM_STEP.recip(), this.preview_area.get().center(), cx);
                }),
                cx,
            ))
            .child(
                div()
                    .w(px(42.0))
                    .text_center()
                    .font_family(MONO)
                    .text_color(rgb(p.muted))
                    .text_size(px(11.0))
                    .child(format!("{:.0}%", self.camera.zoom * 100.0)),
            )
            .child(icon_button(
                "preview-zoom-in",
                "zoom-in",
                IconLabel::None,
                false,
                cx.listener(|this, _, _, cx| {
                    this.zoom_preview(ZOOM_STEP, this.preview_area.get().center(), cx);
                }),
                cx,
            ))
            .child(icon_button(
                "preview-fit",
                "arrows-maximize",
                IconLabel::Text("Fit"),
                false,
                cx.listener(|this, _, _, cx| {
                    this.camera = Camera::default();
                    cx.notify();
                }),
                cx,
            ))
    }

    pub(in crate::ui) fn mask_edit_button(
        &self,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> gpui_component::button::Button {
        let active = self.preview_tool == Tool::EditMask;
        icon_button(
            id,
            if active { "check" } else { "focus-2" },
            IconLabel::Text(if active { "Done" } else { "Edit mask" }),
            active,
            cx.listener(|editor, _, window, cx| editor.toggle_mask_edit(window, cx)),
            cx,
        )
        .w(px(100.0))
    }
}
