use std::{cell::Cell, rc::Rc};

use gpui::{prelude::*, *};

use super::workspace::{
    MIN_EDITOR_WIDTH, MIN_PLAYER_HEIGHT, MIN_PROPERTIES_WIDTH, MIN_TIMELINE_HEIGHT,
};

pub(super) fn limits(preview: Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement {
    canvas(
        move |workspace, window, _| {
            let preview = preview.get();
            let left = preview.size.width;
            let right = workspace.right() - preview.right();
            let top = preview.bottom() - workspace.top();
            let bottom = workspace.bottom() - preview.bottom();
            let tolerance = px(1.0);
            let horizontal = direction(
                left > px(MIN_EDITOR_WIDTH) + tolerance
                    && right < px(super::inspector::MAX_WIDTH) - tolerance,
                right > px(MIN_PROPERTIES_WIDTH) + tolerance,
                CursorStyle::ResizeLeft,
                CursorStyle::ResizeRight,
            );
            let vertical = direction(
                top > px(MIN_PLAYER_HEIGHT) + tolerance,
                bottom > px(MIN_TIMELINE_HEIGHT) + tolerance,
                CursorStyle::ResizeUp,
                CursorStyle::ResizeDown,
            );

            // The hitboxes supply cursor styles only. The split panels still own dragging.
            [
                horizontal.map(|style| {
                    let bounds = Bounds::new(
                        point(preview.right() - px(4.0), workspace.top()),
                        size(px(9.0), workspace.size.height),
                    );
                    (style, window.insert_hitbox(bounds, HitboxBehavior::Normal))
                }),
                vertical.map(|style| {
                    let bounds = Bounds::new(
                        point(preview.left(), preview.bottom() - px(4.0)),
                        size(left, px(9.0)),
                    );
                    (style, window.insert_hitbox(bounds, HitboxBehavior::Normal))
                }),
            ]
        },
        |_, cursors, window, _| {
            for (style, hitbox) in cursors.into_iter().flatten() {
                window.set_cursor_style(style, &hitbox);
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn direction(
    reverse: bool,
    forward: bool,
    reverse_cursor: CursorStyle,
    forward_cursor: CursorStyle,
) -> Option<CursorStyle> {
    match (reverse, forward) {
        (false, true) => Some(forward_cursor),
        (true, false) => Some(reverse_cursor),
        (false, false) => Some(CursorStyle::Arrow),
        (true, true) => None,
    }
}
