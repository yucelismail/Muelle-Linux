//! The menu of an app: its rows, how they look, and what they are called. What
//! they do is in `app.rs`, how the menu gets on the screen in `muelle-wayland`.

mod strings;

use std::{ops::Range, sync::Arc};

use muelle_core::frame::DockEdge;
use muelle_wayland::MenuLayout;

pub use self::strings::Strings;
use crate::{
    label::{
        Text,
        pill::{over, premultiplied, scaled},
    },
    palette::{Color, MenuColors},
    picture::{Picture, Place, Target},
    plate::{Area, Form, Order, Painter, Scene, covered, distance},
};

/// In logical pixels: above the first row and below the last, a row, and the
/// line between two groups with the room around it.
const PAD: u32 = 5;
const ROW: u32 = 24;
const LINE: u32 = 11;
/// How far the plate under the pointer stays away from the sides.
const INSET: f32 = 5.0;
/// From the sides to the middle of a check mark, and to the text on that side
/// and the other.
const CHECK: f32 = 14.0;
const BEFORE: u32 = 24;
const AFTER: u32 = 24;
/// The same where rows have icons, which are this large and this far away.
const BEFORE_ICON: u32 = 32;
pub const ICON: f32 = 16.0;
const TO_ICON: f32 = 9.0;
const WIDTH: std::ops::RangeInclusive<u32> = 180..=346;
/// The shadow is that of a menu without a frame of Windows.
const FORM: Form = Form {
    corner: Some(8.0),
    deviation: 6.0,
    drop: 5.0,
};
/// Between an icon and its menu: that of the labels. Or from the bar, as long as
/// that is larger: where windows may not be, KWin cuts a menu.
pub const GAP: u32 = 8;
/// Room for it: beside the menu, above and below.
pub const SHADOW: (u32, u32, u32) = (18, 13, 23);
const ROW_CORNER: f32 = 5.0;

/// Titles in a menu, and letters of one.
pub const WINDOWS: usize = 12;
pub const TITLE: usize = 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuAction {
    /// Brings the window with this `WindowId::number` to the front.
    Window {
        number: u64,
        title: Arc<str>,
    },
    /// Does what a click on the icon of this app of a group would.
    Member {
        app: Arc<str>,
        name: Arc<str>,
        icon: Option<Arc<str>>,
    },
    Open,
    NewWindow,
    /// Turns it over: the app is in the dock for good, or no longer.
    Keep {
        kept: bool,
    },
    /// Takes a last used app out of the dock.
    Forget,
    Quit,
    /// Has the apps of a group in its place.
    Ungroup,
}

impl MenuAction {
    /// Goes where there is no room: what the others do can only be done here.
    const fn may_go(&self) -> bool {
        matches!(self, Self::Window { .. } | Self::Member { .. })
    }
}

/// What a menu depends on.
#[derive(Clone, Copy, Debug, Default)]
pub struct State {
    /// Somebody knows how to start it.
    pub starts: bool,
    /// It has a window, wherever that is.
    pub open: bool,
    /// Whether it is pinned; `None` if it cannot be.
    pub kept: Option<bool>,
    /// It is only there because it was used last.
    pub recent: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub action: MenuAction,
    /// Comes after a line, unless it is the first of all.
    begins_group: bool,
}

impl Row {
    const fn has_line(&self, index: usize) -> bool {
        self.begins_group && index > 0
    }
}

/// The rows of an app, in the order of Windows. May be empty.
pub fn rows(state: State, windows: Vec<MenuAction>) -> Vec<Row> {
    let start = if state.open {
        MenuAction::NewWindow
    } else {
        MenuAction::Open
    };
    let first = [
        state.starts.then_some(start),
        state.kept.map(|kept| MenuAction::Keep { kept }),
        (state.recent && !state.open).then_some(MenuAction::Forget),
    ];
    let quit = state.open.then_some(MenuAction::Quit);
    grouped([
        windows,
        first.into_iter().flatten().collect(),
        quit.into_iter().collect(),
    ])
}

/// The rows of a group: its apps, and the end of it.
pub fn group_rows(members: Vec<MenuAction>) -> Vec<Row> {
    grouped([members, vec![MenuAction::Ungroup]])
}

fn grouped<const N: usize>(groups: [Vec<MenuAction>; N]) -> Vec<Row> {
    let rows = groups.into_iter().flat_map(|group| {
        let rows = group.into_iter().enumerate();
        rows.map(|(index, action)| Row {
            action,
            begins_group: index == 0,
        })
    });
    rows.collect()
}

/// Where the rows are, one below the other from `top` on, and where they end.
fn places(rows: &[Row], top: u32) -> (Vec<Range<u32>>, u32) {
    let mut y = top;
    let mut places = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        if row.has_line(index) {
            y += LINE;
        }
        places.push(y..y + ROW);
        y += ROW;
    }
    (places, y)
}

/// A menu that is open.
pub struct AppMenu {
    /// Also those that have no room.
    all: Vec<Row>,
    pub rows: Vec<Row>,
    layout: MenuLayout,
    /// To the text.
    before: u32,
}

impl AppMenu {
    /// `text` has the pictures of the names that are there already, for this
    /// scale. The menu does not wait for the others.
    pub fn new<'a>(
        rows: Vec<Row>,
        strings: &Strings,
        scale: f32,
        text: impl Fn(&str) -> Option<&'a Text>,
    ) -> Self {
        let width = |row: &Row| {
            let name = strings.of_action(&row.action);
            text(name).map_or_else(
                || guessed(name),
                |text| (text.width as f32 / scale).ceil() as u32,
            )
        };
        let widest = rows.iter().map(width).max().unwrap_or(0);
        let has_icon = |row: &Row| matches!(row.action, MenuAction::Member { .. });
        let before = if rows.iter().any(has_icon) {
            BEFORE_ICON
        } else {
            BEFORE
        };
        let width = (before + widest + AFTER).clamp(*WIDTH.start(), *WIDTH.end());
        let (places, end) = places(&rows, PAD);
        let layout = MenuLayout {
            size: (width, end + PAD),
            rows: places,
            shadow: SHADOW,
            columns: None,
            loose: false,
            gap: GAP,
            center: None,
        };
        Self {
            all: rows.clone(),
            rows,
            layout,
            before,
        }
    }

    /// Leaves out windows, the last ones first, until the others have room.
    pub fn fit(&mut self, height: u32) -> MenuLayout {
        self.rows.clone_from(&self.all);
        let needed = |rows: &[Row]| places(rows, PAD).1 + PAD;
        while needed(&self.rows) > height {
            let Some(last) = self.rows.iter().rposition(|row| row.action.may_go()) else {
                break;
            };
            // It may be the first of its group, but then it is the only one.
            self.rows.remove(last);
        }
        // Less than a row is left over: half of it above and half below.
        let spare = height.saturating_sub(needed(&self.rows)).min(ROW + LINE);
        self.layout.rows = places(&self.rows, PAD + spare / 2).0;
        self.layout.size.1 = height;
        self.layout()
    }

    /// As it is, or without the rows for which there is no room.
    pub fn within(&mut self, height: u32) -> MenuLayout {
        if self.layout.size.1 <= height {
            return self.layout();
        }
        self.fit(height);
        // No higher than what is left.
        self.fit(places(&self.rows, PAD).1 + PAD)
    }

    /// The apps of a group, also those that have no room.
    pub fn members(&self) -> impl Iterator<Item = &Arc<str>> {
        self.all.iter().filter_map(|row| match &row.action {
            MenuAction::Member { app, .. } => Some(app),
            _ => None,
        })
    }

    pub fn layout(&self) -> MenuLayout {
        self.layout.clone()
    }

    /// Fills every pixel of the buffer. Names that are not there yet are left
    /// out, and so are icons.
    pub fn draw<'a>(
        &self,
        painter: &mut Painter,
        canvas: &mut Canvas<'_>,
        strings: &Strings,
        colors: &MenuColors,
        text: impl Fn(&str) -> Option<&'a Text>,
        icon: impl Fn(&str) -> Option<&'a Picture>,
    ) {
        let scale = canvas.scale;
        let Area {
            x: left,
            y: above,
            width,
            ..
        } = canvas.plate;
        let (left, above, width) = (left as f32, above as f32, width as f32);
        panel(painter, canvas, colors);
        let rim = scale.round().max(1.0);
        // From the side where the text begins, for something this wide.
        let from_side = |away: f32, wide: f32| {
            if strings.right_to_left {
                left + width - away - wide
            } else {
                left + away
            }
        };
        for (index, (row, place)) in self.rows.iter().zip(&self.layout.rows).enumerate() {
            let at = |place: u32| (place as f32).mul_add(scale, above);
            let (top, bottom) = (at(place.start), at(place.end));
            if row.has_line(index) {
                let middle = (LINE as f32 / 2.0).mul_add(-scale, top).floor();
                let inset = 2.0 * INSET * scale;
                let line = (left + inset, middle, 2.0f32.mul_add(-inset, width), rim);
                canvas.plate(line, 0.0, colors.line);
            }
            let mut ink = colors.ink;
            if canvas.highlighted == Some(index) {
                let inset = INSET * scale;
                let wide = 2.0f32.mul_add(-inset, width);
                let under = (left + inset, top, wide, bottom - top);
                canvas.plate(under, ROW_CORNER * scale, colors.highlight);
                ink = colors.on_highlight;
            }
            let middle = f32::midpoint(top, bottom);
            match &row.action {
                MenuAction::Keep { kept: true } => {
                    canvas.check((from_side(CHECK * scale, 0.0), middle), ink);
                }
                MenuAction::Member {
                    icon: Some(name), ..
                } => {
                    if let Some(icon) = icon(name) {
                        let side = (ICON * scale).round();
                        let x = from_side(TO_ICON * scale, side).round();
                        let y = side.mul_add(-0.5, middle).round();
                        canvas.icon(icon, Place { x, y, side });
                    }
                }
                _ => {}
            }
            if let Some(text) = text(strings.of_action(&row.action)) {
                let x = from_side(self.before as f32 * scale, text.width as f32);
                let y = (text.height as f32).mul_add(-0.5, middle).round();
                // One that came later may be wider than was thought.
                let room = INSET.mul_add(scale, rim) as usize;
                canvas.text((x.round(), y), text, ink, room);
            }
        }
        canvas.finish();
    }
}

/// The plate of a menu with its shadow, and nothing on it.
pub fn panel(painter: &mut Painter, canvas: &mut Canvas<'_>, colors: &MenuColors) {
    let scene = Scene {
        size: (canvas.width, canvas.height),
        plate: canvas.plate,
        items: &[],
        icon: 0,
        edge: DockEdge::Bottom,
        scale: canvas.scale,
        order: Order::Rgba,
        form: FORM,
    };
    painter.draw(canvas.pixels, &scene, &colors.panel);
}

/// About how wide a name will be, in logical pixels; rather more than less.
fn guessed(name: &str) -> u32 {
    let of = |letter: char| match letter {
        'i' | 'j' | 'l' | 'I' | ' ' | '.' | ',' | ':' | ';' | '\'' | '|' | '!' => 4,
        'f' | 'r' | 't' | '-' | '(' | ')' | '[' | ']' | '/' => 6,
        'm' | 'w' | 'M' | 'W' | '@' | '%' | '…' | '—' => 13,
        'A'..='Z' => 9,
        ..'\u{1100}' => 8,
        _ => 14,
    };
    name.chars().map(of).sum()
}

/// The buffer of a menu.
pub struct Canvas<'a> {
    pub pixels: &'a mut [u8],
    pub width: usize,
    pub height: usize,
    /// The menu itself: around it is its shadow.
    pub plate: Area,
    pub highlighted: Option<usize>,
    pub scale: f32,
    pub order: Order,
}

impl Canvas<'_> {
    /// Mixes a color into the pixels in this box, x and y before the size, as
    /// far as `cover` says for the middle of each.
    fn mix(
        &mut self,
        (x, y, width, height): (f32, f32, f32, f32),
        color: Color,
        cover: impl Fn(f32, f32) -> f32,
    ) {
        let color = premultiplied(color);
        let within =
            |at: f32, from: usize, length: usize| (at.max(0.0) as usize).clamp(from, from + length);
        let column = |at| within(at, self.plate.x, self.plate.width);
        let row = |at| within(at, self.plate.y, self.plate.height);
        let (left, right) = (column(x), column((x + width).ceil()));
        let rows = row(y)..row((y + height).ceil());
        let pixels = self.pixels.as_chunks_mut::<4>().0;
        for row in rows {
            let line = &mut pixels[row * self.width..][left..right.max(left)];
            for (column, pixel) in (left..).zip(line) {
                let covered = cover(column as f32 + 0.5, row as f32 + 0.5);
                if covered > 0.0 {
                    let by = covered.mul_add(255.0, 0.5) as u8;
                    *pixel = over(scaled(color, by), *pixel);
                }
            }
        }
    }

    pub fn plate(&mut self, area: (f32, f32, f32, f32), radius: f32, color: Color) {
        let (x, y, width, height) = area;
        self.mix(area, color, |at_x, at_y| {
            covered(distance((at_x - x, at_y - y), (width, height), radius))
        });
    }

    pub fn icon(&mut self, icon: &Picture, place: Place) {
        let Area { y, height, .. } = self.plate;
        // Not into the shadow of a menu that was cut.
        if place.y >= y as f32 && place.y + place.side <= (y + height) as f32 {
            let mut target = Target {
                pixels: self.pixels,
                width: self.width,
                order: Order::Rgba,
            };
            icon.small(place.side as usize).draw(&mut target, place);
        }
    }

    /// A check mark around this place.
    fn check(&mut self, (x, y): (f32, f32), color: Color) {
        let scale = self.scale;
        let at = |dx: f32, dy: f32| (dx.mul_add(scale, x), dy.mul_add(scale, y));
        let (start, corner, end) = (at(-4.5, 0.5), at(-1.5, 3.5), at(4.5, -3.5));
        let area = (
            6.0f32.mul_add(-scale, x),
            6.0f32.mul_add(-scale, y),
            12.0 * scale,
            12.0 * scale,
        );
        self.mix(area, color, |at_x, at_y| {
            let point = (at_x, at_y);
            let from = to_line(point, start, corner).min(to_line(point, corner, end));
            covered(0.85f32.mul_add(-scale, from))
        });
    }

    /// Two lines across each other, this far from their middle to each side.
    pub fn cross(&mut self, (x, y): (f32, f32), reach: f32, color: Color) {
        let scale = self.scale;
        let far = reach * scale;
        let around = far + scale;
        let area = (x - around, y - around, 2.0 * around, 2.0 * around);
        self.mix(area, color, |at_x, at_y| {
            let point = (at_x, at_y);
            let down = to_line(point, (x - far, y - far), (x + far, y + far));
            let up = to_line(point, (x - far, y + far), (x + far, y - far));
            covered(0.7f32.mul_add(-scale, down.min(up)))
        });
    }

    /// Nothing of it comes nearer than `room` to a side.
    pub fn text(&mut self, (x, y): (f32, f32), text: &Text, color: Color, room: usize) {
        if text.width == 0 {
            return;
        }
        let ink = premultiplied(color);
        let (left, top) = (x as isize, y as isize);
        let (width, plate) = (self.width, self.plate);
        let columns = plate.x + room..(plate.x + plate.width).saturating_sub(room);
        let rows = plate.y..plate.y + plate.height;
        let pixels = self.pixels.as_chunks_mut::<4>().0;
        let mut put = |column: usize, row: usize, color: [u8; 4]| {
            let x = left.checked_add_unsigned(column);
            let y = top.checked_add_unsigned(row);
            let x = x
                .and_then(|x| usize::try_from(x).ok())
                .filter(|x| columns.contains(x));
            let y = y
                .and_then(|y| usize::try_from(y).ok())
                .filter(|y| rows.contains(y));
            if let (Some(x), Some(y)) = (x, y) {
                let pixel = &mut pixels[y * width + x];
                *pixel = over(color, *pixel);
            }
        };
        for (index, &letter) in text.mask.iter().enumerate().filter(|(_, mask)| **mask > 0) {
            put(index % text.width, index / text.width, scaled(ink, letter));
        }
        if let Some(patch) = text.color.as_ref().filter(|patch| patch.width > 0) {
            for (index, &color) in patch.pixels.iter().enumerate() {
                let (column, row) = (index % patch.width, index / patch.width);
                put(patch.x + column, patch.y + row, color);
            }
        }
    }

    pub fn finish(&mut self) {
        if self.order == Order::Bgra {
            for pixel in self.pixels.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
        }
    }
}

/// Distance of a point to the line between two others.
fn to_line(point: (f32, f32), from: (f32, f32), to: (f32, f32)) -> f32 {
    let (along, off) = (
        (to.0 - from.0, to.1 - from.1),
        (point.0 - from.0, point.1 - from.1),
    );
    let length = along.0.mul_add(along.0, along.1 * along.1);
    let part = (off.0.mul_add(along.0, off.1 * along.1) / length).clamp(0.0, 1.0);
    part.mul_add(-along.0, off.0)
        .hypot(part.mul_add(-along.1, off.1))
}

/// The radius of a menu's corners, in pixels.
pub fn corner(scale: f32) -> f32 {
    FORM.corner.unwrap_or_default() * scale
}

/// The names of all rows, to be drawn before a menu opens.
pub fn names(strings: &Strings) -> Vec<Arc<str>> {
    strings.all().into_iter().map(Arc::from).collect()
}

#[cfg(test)]
mod tests {
    use muelle_config::{Glass, Look, Material};

    use super::*;
    use crate::palette;

    fn actions(state: State) -> Vec<MenuAction> {
        actions_of(&rows(state, Vec::new()))
    }

    fn actions_of(rows: &[Row]) -> Vec<MenuAction> {
        rows.iter().map(|row| row.action.clone()).collect()
    }

    fn windows(count: u64) -> Vec<MenuAction> {
        let window = |number| MenuAction::Window {
            number,
            title: format!("window {number}").into(),
        };
        (0..count).map(window).collect()
    }

    const OPEN: State = State {
        starts: true,
        open: true,
        kept: Some(true),
        recent: false,
    };

    #[test]
    fn an_app_has_the_rows_of_windows() {
        use MenuAction::{Forget, Keep, NewWindow, Open, Quit};
        let keep = |kept| Keep { kept };
        assert_eq!(actions(OPEN), [NewWindow, keep(true), Quit]);
        let closed = State {
            open: false,
            ..OPEN
        };
        assert_eq!(actions(closed), [Open, keep(true)]);
        let recent = State {
            kept: Some(false),
            recent: true,
            ..closed
        };
        assert_eq!(actions(recent), [Open, keep(false), Forget]);
        // It cannot be taken away while it is open.
        let reopened = State {
            open: true,
            ..recent
        };
        assert_eq!(actions(reopened), [NewWindow, keep(false), Quit]);
        // A window of no app.
        let unmatched = State {
            open: true,
            ..State::default()
        };
        assert_eq!(actions(unmatched), [Quit]);
        assert!(actions(State::default()).is_empty());
    }

    #[test]
    fn a_line_is_only_between_rows() {
        let lines = |rows: Vec<Row>| {
            let rows = rows.iter().enumerate();
            rows.filter(|(index, row)| row.has_line(*index)).count()
        };
        assert_eq!(lines(rows(OPEN, Vec::new())), 1);
        assert_eq!(lines(rows(OPEN, windows(3))), 2);
        assert_eq!(lines(group_rows(windows(2))), 1);
        assert_eq!(lines(group_rows(Vec::new())), 0);
        let unmatched = State {
            open: true,
            ..State::default()
        };
        assert_eq!(lines(rows(unmatched, Vec::new())), 0);
        assert_eq!(lines(rows(unmatched, windows(1))), 1);
    }

    #[test]
    fn a_group_with_many_apps_begins_as_high_as_there_is_room() {
        let member = |index: usize| MenuAction::Member {
            app: format!("{index}.desktop").into(),
            name: format!("App {index}").into(),
            icon: None,
        };
        let rows = group_rows((0..40).map(member).collect());
        let mut menu = AppMenu::new(rows, &Strings::of("en"), 1.0, |_| None);
        let whole = menu.layout();
        assert_eq!(menu.within(whole.size.1), whole);
        let less = menu.within(600);
        assert!(less.size.1 <= 600 && less.size.1 > 600 - ROW);
        assert_eq!(less.rows.first(), Some(&(PAD..PAD + ROW)));
        assert_eq!(less.rows.last().map(|row| row.end + PAD), Some(less.size.1));
        // The end of the group is still there, and the others are known.
        assert_eq!(
            menu.rows.last().map(|row| &row.action),
            Some(&MenuAction::Ungroup)
        );
        assert_eq!(menu.members().count(), 40);
        // And as the compositor then says it.
        assert_eq!(menu.fit(less.size.1), less);
    }

    #[test]
    fn windows_go_where_there_is_no_room_and_the_rest_stays() {
        let mut menu = AppMenu::new(rows(OPEN, windows(4)), &Strings::of("en"), 1.0, |_| None);
        let whole = menu.layout();
        // Seven rows, two lines, and what is around them.
        assert_eq!(whole.size.1, 7 * 24 + 2 * 11 + 10);
        // One pixel too few costs a window, and the last one.
        let less = menu.fit(whole.size.1 - 1);
        assert_eq!(less.rows.len(), 6);
        assert_eq!(actions_of(&menu.rows[..3]), windows(3));
        assert_eq!(less.rows[0], 16..40);
        // Without any window there is no line above the first row.
        let least = menu.fit(93);
        assert_eq!(actions_of(&menu.rows), actions(OPEN));
        assert_eq!(least.rows, [5..29, 29..53, 64..88]);
        // Nothing else goes.
        let cut = menu.fit(40);
        assert_eq!((cut.size.1, cut.rows), (40, least.rows));
        // They are back when there is room again.
        assert_eq!(menu.fit(whole.size.1), whole);
    }

    #[test]
    fn the_size_follows_the_widest_name() {
        let strings = Strings::of("en");
        let text = |width| Text {
            width,
            height: 36,
            mask: vec![255; width * 36],
            color: None,
        };
        let (narrow, wide) = (text(100), text(300));
        let menu = AppMenu::new(rows(OPEN, Vec::new()), &strings, 2.0, |name| {
            Some(if name == strings.quit { &wide } else { &narrow })
        });
        let layout = menu.layout();
        assert_eq!(layout.size, (24 + 150 + 24, 5 + 3 * 24 + 11 + 5));
        assert_eq!(layout.rows, [5..29, 29..53, 64..88]);
        // Nothing is known: it opens all the same, and has a sensible size.
        let menu = AppMenu::new(rows(OPEN, Vec::new()), &strings, 1.0, |_| None);
        assert!(WIDTH.contains(&menu.layout().size.0));
        let largest = text(3000);
        let menu = AppMenu::new(rows(OPEN, Vec::new()), &strings, 1.0, |_| Some(&largest));
        assert_eq!(menu.layout().size.0, *WIDTH.end());
    }

    fn colors() -> MenuColors {
        let look = Look {
            material: Material::Standard,
            light: false,
            glass: Glass::Solid,
        };
        palette::menu(look, Some([200, 0, 0]))
    }

    /// The drawn pixels as red, green, blue and alpha, and where the one is
    /// that has this place on the menu.
    fn drawn(
        rows: Vec<Row>,
        strings: &Strings,
        highlighted: Option<usize>,
        cut: usize,
    ) -> (Vec<[u8; 4]>, impl Fn(usize, usize) -> usize + use<>) {
        let text = Text {
            width: 40,
            height: 18,
            mask: vec![255; 40 * 18],
            color: None,
        };
        let menu = AppMenu::new(rows, strings, 1.0, |_| Some(&text));
        let layout = menu.layout();
        let (width, height) = (layout.size.0 as usize, layout.size.1 as usize - cut);
        let (sides, above, below) = layout.shadow;
        let plate = Area {
            x: sides as usize,
            y: above as usize,
            width,
            height,
        };
        let line = width + 2 * plate.x;
        let height = height + (above + below) as usize;
        let mut pixels = vec![0xA5; line * height * 4];
        let mut canvas = Canvas {
            pixels: &mut pixels,
            width: line,
            height,
            plate,
            highlighted,
            scale: 1.0,
            order: Order::Rgba,
        };
        let blue = Picture::new(48, 77, |side| vec![[0, 0, 255, 255]; side * side]);
        menu.draw(
            &mut Painter::default(),
            &mut canvas,
            strings,
            &colors(),
            |_| Some(&text),
            |_| Some(&blue),
        );
        let at = move |x: usize, y: usize| (y + plate.y) * line + x + plate.x;
        (pixels.as_chunks::<4>().0.to_vec(), at)
    }

    #[test]
    fn rows_have_their_text_and_the_right_one_is_highlighted() {
        let (pixels, place) = drawn(rows(OPEN, Vec::new()), &Strings::of("en"), Some(1), 0);
        let at = |x: usize, y: usize| pixels[place(x, y)];
        // Outside of the round corner there is only shadow, and at the ends of
        // the buffer nothing is left of what was there.
        assert!((1..80).contains(&at(0, 0)[3]));
        assert!(pixels[0][3] < 3);
        let fill = at(100, 17);
        assert_eq!(fill[3], 255);
        // The text of the first row.
        assert!(at(25, 17)[0] > 200);
        assert_eq!(at(100, 41), [200, 0, 0, 255]);
        assert_eq!(at(25, 41), [255; 4]);
        assert_eq!(at(100, 76), fill);
        // The check mark is before the text of its row only.
        let marked = |from: usize| (from..from + 24).any(|y| (8..22).any(|x| at(x, y)[1] > 180));
        assert!(marked(29) && !marked(5) && !marked(64));
        // The line between the groups.
        assert_ne!(at(100, 58), fill);
    }

    #[test]
    fn some_languages_are_written_from_the_right() {
        let (pixels, place) = drawn(rows(OPEN, Vec::new()), &Strings::of("ar"), None, 0);
        assert!(pixels[place(180 - 26, 17)][0] > 200);
        assert!(pixels[place(25, 17)][0] < 100);
    }

    #[test]
    fn the_apps_of_a_group_have_their_icons() {
        let member = |icon: Option<&str>| MenuAction::Member {
            app: "a".into(),
            name: "A".into(),
            icon: icon.map(Into::into),
        };
        let rows = || group_rows(vec![member(Some("a")), member(None)]);
        let blue = [0, 0, 255, 255];
        let (pixels, place) = drawn(rows(), &Strings::of("en"), None, 0);
        assert_eq!(pixels[place(17, 17)], blue);
        assert_ne!(pixels[place(17, 41)], blue);
        assert!(pixels[place(33, 17)][0] > 200);
        let (pixels, place) = drawn(rows(), &Strings::of("ar"), None, 0);
        assert_eq!(pixels[place(180 - 18, 17)], blue);
    }

    #[test]
    fn a_menu_that_was_cut_is_drawn_as_far_as_it_goes() {
        let (pixels, place) = drawn(rows(OPEN, Vec::new()), &Strings::of("en"), Some(2), 45);
        // Its highlighted last row would begin in the shadow.
        assert_eq!(pixels[place(100, 66)][0], 0);
    }
}
