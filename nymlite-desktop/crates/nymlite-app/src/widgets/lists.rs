//! Scrollable / virtualised list helpers (egui `ScrollArea::show_rows`).

use std::ops::Range;

use eframe::egui::{Response, ScrollArea, Sense, Ui};

/// Vertical scrollable list that only builds the visible rows. Mirrors the
/// legacy virtualised locations list and the Phase 0 country/gateway list.
pub fn virtual_list(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    row_height: f32,
    row_count: usize,
    add_rows: impl FnOnce(&mut Ui, Range<usize>),
) -> Response {
    let output = ScrollArea::vertical()
        .id_salt(id_salt)
        .auto_shrink([false, false])
        .show_rows(ui, row_height, row_count, add_rows);
    ui.interact(output.inner_rect, output.id, Sense::hover())
}

/// Plain vertical scroll area filling the available space.
pub fn scroll_area(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    add: impl FnOnce(&mut Ui),
) -> Response {
    let output = ScrollArea::vertical()
        .id_salt(id_salt)
        .auto_shrink([false, false])
        .show(ui, add);
    ui.interact(output.inner_rect, output.id, Sense::hover())
}
