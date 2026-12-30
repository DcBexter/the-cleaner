//! What the views have in common: tabs, filters, the list with its rows, and the lines of an explanation.

use super::say::t;
use eframe::egui::{
    self, Align2, Color32, EventFilter, FontId, Id, Key, Modifiers, Rect, Response, RichText, Sense, Ui,
};
use eframe::egui::{pos2, vec2};
use egui::accesskit::{Role, Toggled};
use egui::text::{LayoutJob, TextFormat, TextWrapping};
use rust_bausteine::look::{self, Pal, bold, icon, pal, step};
use std::sync::Arc;

/// The height of every row in every list.
pub const ROW: f32 = 34.0;
const TEXT: f32 = 14.0;
const SMALL: f32 = 12.5;

pub fn title(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(bold(size))
}

pub fn weak(ui: &Ui, text: impl Into<String>) -> RichText {
    RichText::new(text).color(pal(ui).weak)
}

/// A sign with a text beside it in one colour. The sign is only for the eye.
pub fn marked(ui: &mut Ui, sign: &str, text: &str, color: Color32) -> Response {
    let response = ui.add(egui::Label::new(RichText::new(format!("{sign}  {text}")).color(color)).wrap());
    // the text of a label is its value
    response.ctx.accesskit_node_builder(response.id, |node| node.set_value(text));
    response
}

/// Says a button aloud without the sign in front of its text.
fn named(response: Response, name: &str) -> Response {
    response.ctx.accesskit_node_builder(response.id, |node| node.set_label(name));
    response
}

/// Will the system ask for administrator rights? Not when this program has them, or got them before.
fn asks(admin: bool) -> bool {
    admin && !cleaner_core::context::is_elevated() && !cleaner_core::elevate::granted()
}

/// A button whose work asks for administrator rights carries a shield. Whoever has them already is not asked.
fn with_shield(text: &str, admin: bool) -> String {
    if asks(admin) { format!("{}  {text}", icon::SHIELD) } else { text.to_owned() }
}

fn admin_hint(response: Response, admin: bool) -> Response {
    if !asks(admin) {
        return response;
    }
    response.on_hover_text(t("Fragt einmal nach Adminrechten", "Asks once for administrator rights"))
}

pub fn main_button(ui: &mut Ui, text: &str, admin: bool) -> Response {
    let response = named(look::main_button(ui, &with_shield(text, admin)), text);
    admin_hint(response, admin)
}

pub fn danger_button(ui: &mut Ui, text: &str, admin: bool) -> Response {
    let response = named(look::danger_button(ui, &with_shield(text, admin)), text);
    admin_hint(response, admin)
}

pub fn button(ui: &mut Ui, text: &str, admin: bool) -> Response {
    let response = named(look::button(ui, &with_shield(text, admin)), text);
    admin_hint(response, admin)
}

/// A tab of the window, underlined when it is in front. `room` is what it is wider than its name.
pub fn tab(ui: &mut Ui, name: &str, on: bool, room: f32) -> Response {
    let p = pal(ui);
    let color = if on { p.text } else { p.weak };
    let font = if on { bold(TEXT) } else { FontId::proportional(TEXT) };
    // as wide as in bold, so nothing moves when another tab comes to the front
    let width = ui.painter().layout_no_wrap(name.into(), bold(TEXT), color).size().x;
    let (rect, r) = ui.allocate_exact_size(vec2(width + room, ui.available_height()), Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(Role::Tab, true, on, name));
    if r.hovered() || r.has_focus() {
        ui.painter().rect_filled(rect.shrink2(vec2(0.0, step::XS)), 5.0, p.hover);
    }
    if r.has_focus() {
        ui.painter().rect_stroke(rect.shrink2(vec2(0.0, step::XS)), 5.0, (2.0, p.accent), egui::StrokeKind::Inside);
    }
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, name, font, color);
    if on {
        let line = rect.with_min_y(rect.bottom() - 3.0).shrink2(vec2(room / 2.0, 0.0));
        ui.painter().rect_filled(line, 1.5, p.accent);
    }
    r
}

/// One of several filters. `extra` stands weakly behind the name, such as a size.
pub fn chip(ui: &mut Ui, name: &str, extra: &str, on: bool) -> bool {
    let p = pal(ui);
    let mut job = LayoutJob::default();
    let format = |color| TextFormat { font_id: FontId::proportional(SMALL + 0.5), color, ..Default::default() };
    job.append(name, 0.0, format(p.text));
    if !extra.is_empty() {
        job.append(extra, step::S, format(if on { p.text } else { p.weak }));
    }
    let galley = ui.painter().layout_job(job);
    let (rect, r) = ui.allocate_exact_size(galley.size() + vec2(step::XL, step::S + 1.0), Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(Role::RadioButton, true, on, format!("{name} {extra}").trim_end()));
    let fill = match (on, r.hovered()) {
        (true, _) => p.selected,
        (_, true) => p.hover,
        _ => Color32::TRANSPARENT,
    };
    let line = if r.has_focus() { egui::Stroke::new(2.0, p.accent) } else { egui::Stroke::new(1.0, p.line) };
    ui.painter().rect(rect, rect.height() / 2.0, fill, line, egui::StrokeKind::Inside);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, p.text);
    r.clicked()
}

/// A line to search in. Ctrl+F leads here, Esc empties it.
pub fn search(ui: &mut Ui, text: &mut String, width: f32) -> bool {
    let hint = format!("{}  {}", icon::MAGNIFYING_GLASS, t("Suchen", "Search"));
    let edit = egui::TextEdit::singleline(text).hint_text(hint).desired_width(width);
    let r = ui.add(edit.align(Align2::LEFT_CENTER));
    r.ctx.accesskit_node_builder(r.id, |node| node.set_label(t("Suchen", "Search")));
    if ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::F)) {
        r.request_focus();
    }
    // Esc has taken the focus away already
    if r.lost_focus() && ui.input(|input| input.key_pressed(Key::Escape)) && !text.is_empty() {
        text.clear();
        return true;
    }
    r.changed()
}

/// A sign that turns while something is going on. Ten pictures a second are enough, and nothing is drawn without it.
pub fn busy_sign(ui: &mut Ui) {
    let time = ui.input(|input| input.time);
    let (rect, _) = ui.allocate_exact_size(vec2(step::L, step::L), Sense::hover());
    let turn = egui::emath::Rot2::from_angle((time * 5.0 % std::f64::consts::TAU) as f32);
    let galley = ui.painter().layout_no_wrap(icon::CIRCLE_NOTCH.into(), FontId::proportional(16.0), pal(ui).accent);
    let half = galley.size() / 2.0;
    let mut shape = egui::epaint::TextShape::new(rect.center() - turn * half, galley, pal(ui).accent);
    shape.angle = turn.angle();
    ui.painter().add(shape);
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
}

/// What the line of [`news`] is about
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum State {
    Busy,
    Done,
    Failed,
}

/// Says above a list what is going on with it. While that is busy a light runs along its lower edge, so it also catches the eye
/// of somebody who looks at the rows. True when its button was clicked.
pub fn news(ui: &mut Ui, state: State, head: &str, more: &str, button: Option<&str>) -> bool {
    let p = if ui.visuals().dark_mode { &SELECTED_DARK } else { &SELECTED_LIGHT };
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::hover());
    ui.painter().rect_filled(rect, 6.0, p.selected);
    let inside = egui::UiBuilder::new()
        .max_rect(rect.shrink2(vec2(step::M, step::XS)))
        .layout(egui::Layout::right_to_left(egui::Align::Center));
    let clicked = ui
        .scope_builder(inside, |ui| {
            let clicked = button.is_some_and(|name| look::button(ui, name).clicked());
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let mut still = |sign, color| {
                    let (place, _) = ui.allocate_exact_size(vec2(step::L, step::L), Sense::hover());
                    put_sign(ui, place.center(), sign, 16.0, color);
                };
                match state {
                    State::Busy => busy_sign(ui),
                    State::Done => still(icon::CHECK_CIRCLE, p.good),
                    State::Failed => still(icon::WARNING_CIRCLE, p.warn),
                }
                let r = ui.label(RichText::new(head).font(bold(TEXT)).color(p.text));
                // without the number, which would be read out again and again
                r.ctx.accesskit_node_builder(r.id, |node| node.set_live(egui::accesskit::Live::Polite));
                ui.add(egui::Label::new(RichText::new(more).color(p.weak)).truncate());
            });
            clicked
        })
        .inner;
    if state == State::Busy {
        let time = ui.input(|input| input.time);
        let (long, high) = (rect.width() * 0.25, 3.0);
        let left = rect.left() - long + (rect.width() + long) * (time * 0.5).fract() as f32;
        let track = Rect::from_min_max(pos2(rect.left(), rect.bottom() - high), rect.max);
        let light = Rect::from_min_size(pos2(left, track.top()), vec2(long, high)).intersect(track);
        ui.painter().rect_filled(light, 1.5, p.accent);
        // slower than this it stutters
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
    }
    clicked
}

/// Where the middle of a line of text goes. Letters sit low in their line, signs do not, so side by side it is a little
/// higher.
fn middle(rect: Rect) -> f32 {
    rect.center().y - 1.0
}

/// What a list is sorted by. `back` turns it round.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Order<K> {
    pub by: K,
    pub back: bool,
}

impl<K: Copy + PartialEq> Order<K> {
    pub fn new(by: K) -> Self {
        Self { by, back: false }
    }

    /// Puts rows in order that `natural` has sorted the usual way: names from A, sizes from the largest.
    pub fn turn<T>(self, sorted: &mut [T]) {
        if self.back {
            sorted.reverse();
        }
    }
}

/// The names of the columns above a list: each with where it starts, or where it ends for numbers. A click sorts by
/// it, and a second one the other way round. True when the order has changed.
pub fn heads<K: Copy + PartialEq>(ui: &mut Ui, columns: &[(f32, Align2, &str, K)], order: &mut Order<K>) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), step::XL), Sense::hover());
    let p = pal(ui);
    let mut changed = false;
    for (at, (x, side, name, by)) in columns.iter().enumerate() {
        // switched off, the rows are in no order that an arrow could show
        let on = order.by == *by && ui.is_enabled();
        // numbers and sizes start with the largest, so down is their usual way
        let down = (*side == Align2::RIGHT_CENTER) != order.back;
        let text = match on {
            true => format!("{name}  {}", if down { icon::CARET_DOWN } else { icon::CARET_UP }),
            false => (*name).to_owned(),
        };
        let color = if on { p.text } else { p.weak };
        let galley = ui.painter().layout_no_wrap(text, FontId::proportional(SMALL), color);
        let place = side.anchor_size(pos2(rect.left() + x, rect.center().y), galley.size());
        let r = ui.interact(place.expand2(vec2(step::S, step::XS)), ui.scope_id().with(("head", at)), Sense::click());
        r.widget_info(|| {
            let text = format!("{} {name}", t("Sortieren nach", "Sort by"));
            egui::WidgetInfo::labeled(Role::ColumnHeader, true, text)
        });
        if on {
            use egui::accesskit::SortDirection::{Ascending, Descending};
            r.ctx.accesskit_node_builder(r.id, |node| {
                node.set_sort_direction(if down { Descending } else { Ascending });
            });
        }
        if r.hovered() || r.has_focus() {
            ui.painter().rect_filled(r.rect, 4.0, p.hover);
        }
        if r.has_focus() {
            ui.painter().rect_stroke(r.rect, 4.0, (1.5, p.accent), egui::StrokeKind::Inside);
        }
        ui.painter().galley(place.min, galley, color);
        if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            *order = if on { Order { back: !order.back, ..*order } } else { Order::new(*by) };
            changed = true;
        }
    }
    ui.painter().hline(rect.x_range(), rect.bottom(), egui::Stroke::new(1.0, p.line));
    changed
}

/// How far something is, from 0 to 1. `name` says it aloud.
pub fn bar(ui: &mut Ui, share: f32, name: &str) {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), step::M), Sense::hover());
    r.widget_info(|| egui::WidgetInfo::labeled(Role::ProgressIndicator, true, name));
    let (p, round) = (pal(ui), rect.height() / 2.0);
    ui.painter().rect(rect, round, p.field, egui::Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
    let width = (rect.width() * share.clamp(0.0, 1.0)).max(rect.height());
    ui.painter().rect_filled(rect.with_max_x(rect.left() + width), round, p.accent);
}

/// Text in a part of a row, cut with "…" when there is no room. Returns where it ends.
pub fn put(ui: &Ui, rect: Rect, text: &str, font: FontId, color: Color32) -> f32 {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = TextWrapping::truncate_at_width(rect.width().max(0.0));
    let galley = ui.painter().layout_job(job);
    let end = rect.left() + galley.size().x;
    ui.painter().galley(pos2(rect.left(), middle(rect) - galley.size().y / 2.0), galley, color);
    end
}

pub fn put_text(ui: &Ui, rect: Rect, text: &str, color: Color32) -> f32 {
    put(ui, rect, text, FontId::proportional(TEXT), color)
}

pub fn put_small(ui: &Ui, rect: Rect, text: &str, color: Color32) -> f32 {
    put(ui, rect, text, FontId::proportional(SMALL), color)
}

pub fn put_right(ui: &Ui, rect: Rect, text: &str, color: Color32) {
    ui.painter().text(pos2(rect.right(), middle(rect)), Align2::RIGHT_CENTER, text, FontId::proportional(TEXT), color);
}

pub fn put_sign(ui: &Ui, center: egui::Pos2, sign: &str, size: f32, color: Color32) {
    ui.painter().text(center, Align2::CENTER_CENTER, sign, FontId::proportional(size), color);
}

/// A checkbox inside of a row, drawn like those of egui. It has no stop of its own for the Tab key: Space on the row
/// does the same. `None` is the state in between.
pub fn tick(ui: &Ui, rect: Rect, id: Id, on: Option<bool>, name: &str) -> bool {
    let r = ui.interact(rect, id, Sense::CLICK);
    r.widget_info(|| egui::WidgetInfo::selected(Role::CheckBox, true, on == Some(true), name));
    if on.is_none() {
        r.ctx.accesskit_node_builder(r.id, |node| node.set_toggled(Toggled::Mixed));
    }
    let p = pal(ui);
    let square = Rect::from_center_size(rect.center(), vec2(step::L, step::L));
    let line = ui.style().interact(&r).bg_stroke;
    if on == Some(false) {
        ui.painter().rect(square, 4.0, p.field, line, egui::StrokeKind::Inside);
    } else {
        ui.painter().rect_filled(square, 4.0, p.accent);
        let sign = if on.is_some() { icon::CHECK } else { icon::MINUS };
        put_sign(ui, square.center(), sign, SMALL, p.on_accent);
    }
    r.clicked()
}

/// A switch inside of a row: on or off right now, not a choice for later.
pub fn switch(ui: &Ui, rect: Rect, id: Id, on: bool, enabled: bool, name: &str) -> bool {
    let r = ui.interact(rect, id, if enabled { Sense::CLICK } else { Sense::hover() });
    r.widget_info(|| egui::WidgetInfo::selected(Role::Switch, enabled, on, name));
    let p = pal(ui);
    let pill = Rect::from_center_size(rect.center(), vec2(34.0, 18.0));
    let fade = if enabled { 1.0 } else { 0.4 };
    let edge = if on { p.accent } else { p.weak };
    let (fill, knob) = if on { (p.accent, p.on_accent) } else { (p.field, p.weak) };
    let line = egui::Stroke::new(1.0, edge.gamma_multiply(fade));
    ui.painter().rect(pill, 9.0, fill.gamma_multiply(fade), line, egui::StrokeKind::Inside);
    let x = if on { pill.right() - 9.0 } else { pill.left() + 9.0 };
    ui.painter().circle_filled(pos2(x, pill.center().y), 5.5, knob.gamma_multiply(fade));
    r.on_hover_cursor(if enabled { egui::CursorIcon::PointingHand } else { egui::CursorIcon::Default }).clicked()
}

/// The colours for text in the current row. Weak and coloured text is too hard to read on its background.
const fn on_selected(p: &Pal) -> Pal {
    Pal { weak: p.text, accent: p.text, warn: p.text, good: p.text, ..*p }
}

static SELECTED_DARK: Pal = on_selected(&look::DARK);
static SELECTED_LIGHT: Pal = on_selected(&look::LIGHT);

/// What the keyboard or the mouse did in a [`list`].
#[derive(Default)]
pub struct Did {
    /// This row is the current one now.
    pub moved: Option<usize>,
    /// Space on the current row
    pub space: bool,
    /// The pointer is over the list, so its rows had better stay where they are.
    pub hovered: bool,
    /// The row under the pointer
    pub under: Option<usize>,
}

/// What keeps the row under the pointer where it is while others come in above it.
#[derive(Clone, Copy, Default)]
struct Hold {
    /// So far the list was scrolled for that. Once the pointer is gone it goes back.
    by: f32,
    /// Where it was scrolled to. Until the pointer is gone the list is long enough for it, if need be with empty room.
    to: f32,
    hovered: bool,
}

/// For the next picture of this [`list`]: so much came in above the row under the pointer, which stays where it is.
pub fn hold(ui: &Ui, name: &str, by: f32) {
    ui.data_mut(|data| data.insert_temp(Id::unique(("shift", name)), by));
}

/// A list that draws only the rows in sight. It is one stop for the Tab key; inside of it the arrows, Page up and down,
/// Home and End lead on. `row` paints a row with the colours it gets, and says aloud what it is. `reveal` scrolls to the
/// current row.
pub fn list(
    ui: &mut Ui,
    name: &str,
    rows: usize,
    current: Option<usize>,
    reveal: bool,
    mut row: impl FnMut(&mut Ui, usize, Rect, &Response, &Pal),
) -> Did {
    let mut did = Did::default();
    let of_list = |what: &str| Id::unique((what, name));
    let (id, offset_id, stop_id) = (of_list("row"), of_list("offset"), of_list("stop"));
    let high = ui.available_height();
    let page = ((high / ROW) as usize).max(2) - 1;
    let hold_id = of_list("hold");
    let shift = ui.data_mut(|data| data.remove_temp::<f32>(of_list("shift"))).unwrap_or(0.0);
    let mut hold = ui.data(|data| data.get_temp::<Hold>(hold_id)).unwrap_or_default();
    let mut offset = ui.data(|data| data.get_temp::<f32>(offset_id)).unwrap_or(0.0);
    let mut scroll = None;
    if shift != 0.0 {
        offset = (offset + shift).max(0.0);
        (hold.by, hold.to) = (hold.by + shift, offset);
        scroll = Some(offset);
    } else if hold.by != 0.0 && !hold.hovered {
        // whoever has scrolled since then wants to be there
        let back = if (offset - hold.to).abs() < 1.0 { offset - hold.by } else { offset };
        offset = back.min(rows as f32 * ROW - high).max(0.0);
        hold = Hold::default();
        scroll = Some(offset);
    }
    let mut current = current.filter(|&at| at < rows);
    let mut reveal = reveal;
    // the row that was the stop in the last picture, and whether it was the current one
    let last = ui.data(|data| data.get_temp::<(usize, bool)>(stop_id));
    let mut focused = None;
    if let Some((was, was_current)) = last.filter(|(at, _)| rows > 0 && ui.memory(|m| m.has_focus(id.with(at)))) {
        // Rows may have come in above it or changed their places. The keyboard stays with what is current.
        let at = current.filter(|_| was_current || reveal).unwrap_or(was).min(rows - 1);
        let next = ui.input_mut(|input| {
            let mut hit = |key| input.consume_key(Modifiers::NONE, key);
            did.space = hit(Key::Space);
            if hit(Key::ArrowDown) {
                Some(at + 1)
            } else if hit(Key::ArrowUp) {
                Some(at.saturating_sub(1))
            } else if hit(Key::PageDown) {
                Some(at + page)
            } else if hit(Key::PageUp) {
                Some(at.saturating_sub(page))
            } else if hit(Key::Home) {
                Some(0)
            } else if hit(Key::End) {
                Some(rows - 1)
            } else {
                None
            }
        });
        if did.space && current != Some(at) {
            did.moved = Some(at);
        }
        if let Some(next) = next.map(|next| next.min(rows - 1)) {
            (did.moved, current, reveal) = (Some(next), Some(next), true);
        }
        let at = did.moved.unwrap_or(at);
        if at != was {
            ui.memory_mut(|memory| memory.request_focus(id.with(at)));
            // not away from under the pointer
            reveal |= shift == 0.0;
        }
        focused = Some(at);
    }

    ui.spacing_mut().item_spacing.y = 0.0;
    let mut area = egui::ScrollArea::vertical().id_salt(name).auto_shrink([false, false]);
    if let Some(y) = focused.or(current).filter(|_| reveal).and_then(|at| offset_for(at, offset, high)).or(scroll) {
        area = area.vertical_scroll_offset(y);
        // egui still takes the length of the last picture for the end of the list. With new rows it would spring back to
        // there, and the row with the keyboard would be out of sight and lose it.
        ui.spacing_mut().scroll.kinetic.rubber_band = false;
    }
    let mut stop = None;
    let least = if hold.by == 0.0 { 0 } else { ((hold.to + high) / ROW).ceil() as usize };
    let seen = area.show_rows(ui, ROW, rows.max(least), |ui, range| {
        let range = range.start.min(rows)..range.end.min(rows);
        // room for the scroll bar
        let width = ui.available_width() - step::M;
        // What is out of sight is not drawn and cannot be reached with the Tab key, the first row in sight takes over
        // then. Some rows are drawn that nobody sees.
        let (top, sight) = (ui.cursor().top(), ui.clip_rect().y_range());
        let in_sight = |at: &usize| sight.contains(top + ((at - range.start) as f32 + 0.5) * ROW);
        let drawn = |at: Option<usize>| at.filter(|at| range.contains(at));
        stop = drawn(focused).or(drawn(current).filter(in_sight)).or_else(|| range.clone().find(in_sight));
        for at in range {
            let (rect, _) = ui.allocate_exact_size(vec2(width, ROW), Sense::hover());
            let sense = if Some(at) == stop { Sense::click() } else { Sense::CLICK };
            let r = ui.interact(rect, id.with(at), sense);
            let mut p = pal(ui);
            if Some(at) == current {
                p = if ui.visuals().dark_mode { &SELECTED_DARK } else { &SELECTED_LIGHT };
                ui.painter().rect_filled(rect, 6.0, p.selected);
            } else if r.hovered() {
                ui.painter().rect_filled(rect, 6.0, p.hover);
            }
            if r.has_focus() {
                let filter = EventFilter { vertical_arrows: true, ..Default::default() };
                ui.memory_mut(|memory| memory.set_focus_lock_filter(r.id, filter));
                ui.painter().rect_stroke(rect, 6.0, (1.5, pal(ui).accent), egui::StrokeKind::Inside);
            }
            // not what `r` says: that is about the last picture, in which another row may have been here
            if ui.rect_contains_pointer(rect) {
                did.under = Some(at);
            }
            // the menu of a row is about the row that is marked
            if r.clicked() || r.secondary_clicked() {
                r.request_focus();
                did.moved = Some(at);
            }
            row(ui, at, rect, &r, p);
        }
    });
    ui.data_mut(|data| {
        data.insert_temp(offset_id, seen.state.clamped_offset().y);
        if let Some(at) = did.moved.or(stop) {
            data.insert_temp(stop_id, (at, did.moved.or(current) == Some(at)));
        }
    });
    // a menu belongs to a row and may reach beyond the list
    did.hovered = ui.rect_contains_pointer(seen.inner_rect) || egui::Popup::is_any_open(ui.ctx());
    if hold.hovered && !did.hovered {
        ui.ctx().request_repaint();
    }
    hold.hovered = did.hovered;
    ui.data_mut(|data| data.insert_temp(hold_id, hold));
    did
}

/// Where to scroll so this row is in sight, `None` when it is already.
fn offset_for(at: usize, now: f32, high: f32) -> Option<f32> {
    let top = at as f32 * ROW;
    if top < now {
        Some(top)
    } else if top + ROW > now + high {
        Some((top + ROW - high).max(0.0))
    } else {
        None
    }
}

/// From here on scroll bars are there as long as there is more to read, not only under the pointer.
pub fn steady_bar(ui: &mut Ui) {
    use egui::style::ScrollStyle;
    ui.spacing_mut().scroll = ScrollStyle {
        foreground_color: true,
        dormant_background_opacity: 0.0,
        dormant_handle_opacity: 0.4,
        ..ScrollStyle::thin()
    };
}

/// An explanation that may be longer than its place. Then its scroll bar is always there, and it is a stop for the Tab
/// key where the arrows lead on.
pub fn reading(ui: &mut Ui, name: &str, content: impl FnOnce(&mut Ui)) {
    let id = Id::unique(("reading", name));
    let mut area = egui::ScrollArea::vertical().id_salt(name).min_scrolled_height(0.0).auto_shrink([false, false]);
    let high = ui.available_height();
    if ui.memory(|memory| memory.has_focus(id)) {
        let step = ui.input_mut(|input| {
            let mut hit = |key| f32::from(input.consume_key(Modifiers::NONE, key));
            ROW * (hit(Key::ArrowDown) - hit(Key::ArrowUp)) + high * (hit(Key::PageDown) - hit(Key::PageUp))
        });
        if step != 0.0 {
            let offset = ui.data(|data| data.get_temp::<f32>(id)).unwrap_or(0.0);
            area = area.vertical_scroll_offset((offset + step).max(0.0));
        }
    }
    let seen = ui
        .scope(|ui| {
            steady_bar(ui);
            area.show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = step::XS;
                content(ui);
            })
        })
        .inner;
    ui.data_mut(|data| data.insert_temp(id, seen.state.clamped_offset().y));
    if seen.content_size.y <= seen.inner_rect.height() + 1.0 {
        return;
    }
    let r = ui.interact(seen.inner_rect, id, Sense::focusable_noninteractive());
    r.widget_info(|| egui::WidgetInfo::labeled(Role::Group, true, t("Erklärung", "Explanation")));
    if r.has_focus() {
        let filter = EventFilter { vertical_arrows: true, ..Default::default() };
        ui.memory_mut(|memory| memory.set_focus_lock_filter(id, filter));
        ui.painter().rect_stroke(seen.inner_rect, 4.0, (1.5, pal(ui).accent), egui::StrokeKind::Outside);
    }
}

/// At the end of what can be scrolled: brings into sight what the keyboard has just come to. Boxes, choices and links do
/// not do that by themselves, and nobody wants to switch something unseen.
pub fn follow_focus(ui: &mut Ui, name: &str) {
    let id = Id::unique(("focus", name));
    let focused = ui.memory(|memory| memory.focused());
    let before = ui.data(|data| data.get_temp::<Option<Id>>(id)).flatten();
    if focused == before {
        return;
    }
    ui.data_mut(|data| data.insert_temp(id, focused));
    if let Some(r) = focused.and_then(|id| ui.ctx().read_response(id)).filter(|r| r.layer_id == ui.layer_id()) {
        // what is at the top of the page is in the bar above it
        if ui.min_rect().contains_rect(r.rect) {
            ui.scroll_to_rect(r.rect.expand(step::S), None);
        }
    }
}

/// The first line of an explanation: what it is about, and the buttons at the right. They come from the right to the
/// left.
pub fn headline(ui: &mut Ui, text: &str, buttons: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            buttons(ui);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(title(text, 15.0)).truncate());
            });
        });
    });
}

/// A fact in an explanation: a word in front, then what it says.
pub fn fact(ui: &mut Ui, name: &str, value: &str) {
    fact_with(ui, name, |ui| ui.add(egui::Label::new(value).wrap()));
}

/// The same with something else than text behind the word.
pub fn fact_with<R>(ui: &mut Ui, name: &str, value: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal_top(|ui| {
        let word = weak(ui, name);
        ui.allocate_ui(vec2(64.0, 0.0), |ui| {
            ui.set_min_width(64.0);
            ui.label(word);
        });
        ui.vertical(|ui| value(ui)).inner
    })
    .inner
}

/// Where something comes from: an address becomes a link.
pub fn source(ui: &mut Ui, source: &str) {
    if let Some(host) = source.strip_prefix("https://").and_then(|rest| rest.split('/').next()) {
        ui.hyperlink_to(host, source).on_hover_text(source);
    } else {
        ui.add(egui::Label::new(source).truncate());
    }
}

/// A path with "…" in the middle when it is too long: the drive and the name say the most.
pub fn path(ui: &mut Ui, text: &str, color: Color32) {
    let (width, font) = (ui.available_width(), FontId::proportional(SMALL));
    let whole = ui.painter().layout_no_wrap(text.to_owned(), font.clone(), color).size().x;
    let shown: Arc<str> = if whole <= width {
        text.into()
    } else {
        let letters: Vec<char> = text.chars().collect();
        // a little less than fits on average, because letters differ in width
        let room = (letters.len() as f32 * width / whole * 0.95) as usize;
        let (front, back) = (room * 2 / 5, room.saturating_sub(room * 2 / 5 + 1));
        let cut = letters[..front].iter().chain(&['…']).chain(&letters[letters.len() - back..]);
        cut.collect::<String>().into()
    };
    let r = ui.add(egui::Label::new(RichText::new(&*shown).font(font).color(color)).truncate());
    if whole > width {
        r.on_hover_text(text);
    }
}

/// The middle of an empty view: a sign, one sentence, and why.
pub fn empty(ui: &mut Ui, sign: &str, color: Color32, head: &str, below: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.3).max(step::XL)); // look: a third from the top
        ui.label(RichText::new(sign).size(40.0).color(color));
        ui.label(title(head, 17.0));
        ui.label(weak(ui, below));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrolls_only_as_far_as_needed() {
        assert_eq!(offset_for(0, 0.0, 10.0 * ROW), None);
        assert_eq!(offset_for(9, 0.0, 10.0 * ROW), None);
        assert_eq!(offset_for(10, 0.0, 10.0 * ROW), Some(ROW));
        assert_eq!(offset_for(3, 5.0 * ROW, 10.0 * ROW), Some(3.0 * ROW));
    }

    /// WCAG 2: 4.5 to 1 for small text, 3 to 1 for a frame that shows where the keyboard is.
    #[test]
    fn everything_can_be_told_from_its_background() {
        let light = |color: Color32| {
            let [r, g, b, _] = egui::Rgba::from(color).to_array();
            0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
        };
        let contrast = |a, b| (light(a) / light(b)).max(light(b) / light(a));
        for (p, selected) in [(&look::DARK, &SELECTED_DARK), (&look::LIGHT, &SELECTED_LIGHT)] {
            let rows = [(p, p.back), (p, p.hover), (selected, p.selected)];
            for (p, back) in rows {
                for text in [p.text, p.weak, p.accent, p.warn] {
                    assert!(contrast(text, back) >= 4.5, "{text:?} on {back:?}: {:.2}", contrast(text, back));
                }
            }
            for back in [p.back, p.hover, p.selected] {
                assert!(contrast(p.accent, back) >= 3.0, "the frame on {back:?}: {:.2}", contrast(p.accent, back));
            }
        }
    }
}
