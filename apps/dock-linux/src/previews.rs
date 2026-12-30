//! The windows of an app beside its icon while the pointer rests on that
//! (`multi_window_view.rs` in `apps/dock/src`): a card for each, with its title
//! and a button that closes it. When it comes and goes is in `preview.rs` of
//! `muelle-wayland`.

use std::{
    ops::Range,
    sync::Arc,
    time::{Duration, Instant},
};

use muelle_core::{
    frame::DockEdge,
    layout::Rect,
    preview::{CLOSE_BUTTON_DIAMETER, CLOSE_BUTTON_INSET, close_button_bounds},
};
use muelle_wayland::{Kept, MenuLayout, MenuPlace};

use crate::{
    group::shortened,
    label::{Text, pill::scaled},
    menu::{Canvas, GAP, SHADOW, panel},
    palette::{Color, MenuColors, rgba, white},
    picture::{Picture, Place},
    plate::Painter,
};

/// Those of Windows, in logical pixels; a card there is higher, for the picture
/// of its window below the title.
const PADDING: u32 = 6;
const WIDTH: u32 = 216;
const HEIGHT: u32 = 30;
/// Cards beside each other, or below each other beside a dock on a side.
const MOST: usize = 5;
const CORNER: f32 = 8.0;
/// From the left side of a card to the icon, its side, and to the title.
const TO_ICON: f32 = 8.0;
pub const ICON: f32 = 18.0;
const TO_TITLE: f32 = 33.0;
/// Between the title and the button.
const BESIDE: f32 = 4.0;
/// Letters of a title; what does not fit fades out.
pub const TITLE: usize = 40;
const OPENS: Duration = Duration::from_millis(200);
const CLOSE: Color = rgba(232, 65, 60, 255);
/// Half the side of its cross.
const CROSS: f32 = 3.5;

/// A window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    /// `WindowId::number`.
    pub number: u64,
    pub title: Arc<str>,
}

struct Shown {
    card: Card,
    /// The title before, until there is a picture of this one.
    before: Option<Arc<str>>,
}

/// What a click is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Activate(u64),
    Close(u64),
}

pub struct View {
    cards: Vec<Shown>,
    pub icon: Option<Arc<str>>,
    /// Cards beside each other.
    columns: usize,
    /// How many have room.
    fits: usize,
    height: u32,
    /// `None` until it is drawn.
    opened: Option<Instant>,
    /// It was there before, with other cards.
    again: bool,
}

const fn along(cards: usize, card: u32) -> u32 {
    cards as u32 * (card + PADDING) + PADDING
}

/// How many cards of this length have room in that, but at least one.
fn most(room: u32, card: u32) -> usize {
    (room.saturating_sub(PADDING) / (card + PADDING)).max(1) as usize
}

impl View {
    pub fn new(cards: Vec<Card>, icon: Option<Arc<str>>, place: &MenuPlace, again: bool) -> Self {
        let (width, height) = place.room;
        let count = cards.len();
        let columns = if place.edge == DockEdge::Bottom {
            count.min(MOST).min(most(width, WIDTH))
        } else {
            let rows = MOST.min(most(height, HEIGHT));
            let wide = most(width.saturating_sub(GAP), WIDTH);
            count.div_ceil(rows).min(wide)
        };
        let columns = columns.max(1);
        let room = if place.edge == DockEdge::Bottom {
            height.saturating_sub(GAP)
        } else {
            height
        };
        let rows = count.div_ceil(columns).min(most(room, HEIGHT));
        let shown = |card| Shown { card, before: None };
        Self {
            cards: cards.into_iter().map(shown).collect(),
            icon,
            columns,
            fits: count.min(rows * columns),
            height: along(rows, HEIGHT),
            opened: None,
            again,
        }
    }

    /// Its corner, in logical pixels.
    fn corner(&self, index: usize) -> (u32, u32) {
        (
            along(index % self.columns, WIDTH),
            along(index / self.columns, HEIGHT),
        )
    }

    /// First the cards, then their buttons, which are above them.
    pub fn layout(&self) -> MenuLayout {
        let cards = (0..self.fits).map(|index| self.corner(index));
        let buttons = cards.clone().map(|(x, y)| {
            let card = Rect {
                x: x as f32,
                y: y as f32,
                width: WIDTH as f32,
                height: HEIGHT as f32,
            };
            let hit = close_button_bounds(card, 1.0).hit;
            let range = |from: f32, length: f32| -> Range<u32> {
                from.round() as u32..(from + length).round() as u32
            };
            (range(hit.x, hit.width), range(hit.y, hit.height))
        });
        let cards = cards.map(|(x, y)| (x..x + WIDTH, y..y + HEIGHT));
        let (columns, rows) = cards.chain(buttons).unzip();
        MenuLayout {
            size: (along(self.columns, WIDTH), self.height),
            rows,
            columns: Some(columns),
            loose: false,
            gap: GAP,
            center: None,
            shadow: SHADOW,
        }
    }

    /// It can only be this high.
    pub fn fit(&mut self, height: u32) -> MenuLayout {
        self.height = height;
        let rows = (height.saturating_sub(PADDING) / (HEIGHT + PADDING)) as usize;
        self.fits = self.cards.len().min(rows * self.columns);
        self.layout()
    }

    pub fn hit(&self, row: usize, closes: bool) -> Option<Hit> {
        let index = if row < self.fits {
            row
        } else {
            row - self.fits
        };
        let number = self.cards.get(index).filter(|_| index < self.fits)?;
        let number = number.card.number;
        Some(if row < self.fits && !closes {
            Hit::Activate(number)
        } else {
            Hit::Close(number)
        })
    }

    /// Takes the windows as they are now. A new title waits until the one before
    /// is drawn, or cannot be: some programs change it many times a second.
    pub fn follow(&mut self, cards: Vec<Card>, is_done: impl Fn(&str) -> bool) -> Kept {
        let before = self.cards.len();
        let is_open = |shown: &Shown| cards.iter().any(|card| card.number == shown.card.number);
        self.cards.retain(is_open);
        let numbers = self.cards.iter().map(|shown| shown.card.number);
        if cards.is_empty() || !numbers.eq(cards.iter().map(|card| card.number)) {
            return Kept::Gone;
        }
        let mut kept = Kept::Same;
        if self.cards.len() < before {
            self.columns = self.columns.min(self.cards.len());
            let rows = self.cards.len().div_ceil(self.columns);
            // The compositor may have left it less room.
            kept = Kept::Smaller(self.fit(self.height.min(along(rows, HEIGHT))));
        }
        for (shown, card) in self.cards.iter_mut().zip(cards) {
            if shown.card.title != card.title && is_done(&shown.card.title) {
                let before = std::mem::replace(&mut shown.card, card);
                shown.before = Some(before.title);
                if kept == Kept::Same {
                    kept = Kept::Redrawn;
                }
            }
        }
        kept
    }

    /// Those that there are to be pictures of.
    pub fn titles(&self) -> Vec<Arc<str>> {
        let titles = self.cards.iter().flat_map(|shown| {
            let title = Some(&shown.card.title);
            title.into_iter().chain(&shown.before).cloned()
        });
        titles.collect()
    }

    /// Fills every pixel. Returns whether it is still coming.
    pub fn draw<'a>(
        &mut self,
        painter: &mut Painter,
        canvas: &mut Canvas<'_>,
        colors: &MenuColors,
        text: impl Fn(&str) -> Option<&'a Text>,
        icon: Option<&Picture>,
    ) -> bool {
        let opened = self.opened.get_or_insert_with(Instant::now).elapsed();
        panel(painter, canvas, colors);
        let scale = canvas.scale;
        let origin = (canvas.plate.x as f32, canvas.plate.y as f32);
        let lit = canvas.highlighted;
        for (index, shown) in self.cards.iter().take(self.fits).enumerate() {
            let (x, y) = self.corner(index);
            let at = |x: f32, y: f32| (x.mul_add(scale, origin.0), y.mul_add(scale, origin.1));
            let (left, top) = at(x as f32, y as f32);
            let (width, height) = (WIDTH as f32 * scale, HEIGHT as f32 * scale);
            let on_button = lit == Some(index + self.fits);
            let (under, ink) = if lit == Some(index) {
                (colors.highlight, colors.on_highlight)
            } else {
                (colors.line, colors.ink)
            };
            canvas.plate((left, top, width, height), CORNER * scale, under);
            let middle = height.mul_add(0.5, top);
            if let Some(icon) = icon {
                let side = (ICON * scale).round();
                let x = TO_ICON.mul_add(scale, left).round();
                let y = side.mul_add(-0.5, middle).round();
                canvas.icon(icon, Place { x, y, side });
            }
            let title = text(&shown.card.title).or_else(|| text(shown.before.as_deref()?));
            if let Some(title) = title {
                let button = CLOSE_BUTTON_INSET + CLOSE_BUTTON_DIAMETER;
                let room = (WIDTH as f32 - TO_TITLE - button - BESIDE) * scale;
                let title = shortened(title, room.max(1.0) as usize, scale);
                let x = TO_TITLE.mul_add(scale, left).round();
                let y = (title.height as f32).mul_add(-0.5, middle).round();
                canvas.text((x, y), &title, ink, 0);
            }
            let card = Rect {
                x: left,
                y: top,
                width,
                height,
            };
            let button = close_button_bounds(card, scale).visual;
            let ink = if on_button {
                let area = (button.x, button.y, button.width, button.height);
                canvas.plate(area, button.width / 2.0, CLOSE);
                white(255)
            } else {
                ink
            };
            let center = (
                button.width.mul_add(0.5, button.x),
                button.height.mul_add(0.5, button.y),
            );
            canvas.cross(center, CROSS, ink);
        }
        let come = if self.again {
            1.0
        } else {
            (opened.as_secs_f32() / OPENS.as_secs_f32()).min(1.0)
        };
        if come < 1.0 {
            let part = (1.0 - (1.0 - come).powi(3)).mul_add(255.0, 0.5) as u8;
            for pixel in canvas.pixels.as_chunks_mut::<4>().0 {
                *pixel = scaled(*pixel, part);
            }
        }
        canvas.finish();
        come < 1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cards(count: u64) -> Vec<Card> {
        let card = |number| Card {
            number,
            title: format!("window {number}").into(),
        };
        (1..=count).map(card).collect()
    }

    fn view(count: u64, edge: DockEdge, room: (u32, u32)) -> View {
        let place = MenuPlace {
            edge,
            room,
            icon: 48,
            scale: 120,
        };
        View::new(cards(count), None, &place, false)
    }

    const SCREEN: (u32, u32) = (1920, 900);

    #[test]
    fn cards_are_side_by_side_or_below_each_other() {
        let two = view(2, DockEdge::Bottom, SCREEN).layout();
        assert_eq!(two.size, (450, 42));
        assert_eq!(two.rows[..2], [6..36, 6..36]);
        assert_eq!(two.columns.unwrap_or_default()[..2], [6..222, 228..444]);
        let side = view(2, DockEdge::Left, SCREEN).layout();
        assert_eq!(side.size, (228, 78));
        assert_eq!(side.rows[..2], [6..36, 42..72]);
        assert_eq!(view(7, DockEdge::Bottom, SCREEN).layout().size, (1116, 78));
        assert_eq!(view(7, DockEdge::Right, SCREEN).layout().size, (450, 150));
    }

    #[test]
    fn all_cards_and_buttons_are_in_it() {
        for edge in [DockEdge::Bottom, DockEdge::Left] {
            for (count, room) in [(1, SCREEN), (12, SCREEN), (30, (500, 130)), (3, (10, 10))] {
                let view = view(count, edge, room);
                let layout = view.layout();
                let columns = layout.columns.unwrap_or_default();
                assert_eq!(layout.rows.len(), 2 * view.fits);
                assert_eq!(columns.len(), layout.rows.len());
                assert!(view.fits >= 1);
                assert!(layout.rows.iter().all(|row| row.end <= layout.size.1));
                assert!(columns.iter().all(|column| column.end <= layout.size.0));
                if room.0 > 228 {
                    assert!(layout.size.0 <= room.0 && layout.size.1 <= room.1);
                }
            }
        }
    }

    #[test]
    fn a_card_activates_and_its_button_closes() {
        let mut view = view(3, DockEdge::Left, SCREEN);
        assert_eq!(view.hit(1, false), Some(Hit::Activate(2)));
        // The middle button.
        assert_eq!(view.hit(1, true), Some(Hit::Close(2)));
        assert_eq!(view.hit(4, false), Some(Hit::Close(2)));
        assert_eq!(view.hit(6, false), None);
        // The compositor leaves room for two.
        assert_eq!(view.fit(80).rows.len(), 4);
        assert_eq!(view.hit(2, false), Some(Hit::Close(1)));
        assert_eq!(view.hit(4, false), None);
        assert_eq!(view.fit(114).rows.len(), 6);
        assert_eq!(view.fit(0).rows.len(), 0);
        assert_eq!(view.hit(0, false), None);
    }

    #[test]
    fn titles_follow_once_the_one_before_is_drawn() {
        let mut view = view(2, DockEdge::Bottom, SCREEN);
        assert_eq!(view.follow(cards(2), |_| true), Kept::Same);
        let mut other = cards(2);
        other[1].title = "new".into();
        assert_eq!(view.follow(other.clone(), |_| false), Kept::Same);
        assert_eq!(view.follow(other, |_| true), Kept::Redrawn);
        let titles: Vec<_> = view.titles();
        assert_eq!(titles, ["window 1".into(), "new".into(), "window 2".into()]);
        assert_eq!(view.follow(cards(3), |_| true), Kept::Gone);
    }

    #[test]
    fn it_gets_smaller_when_a_window_closes() {
        let mut view = view(7, DockEdge::Bottom, SCREEN);
        let mut left = cards(7);
        left.remove(1);
        left.pop();
        let kept = view.follow(left.clone(), |_| true);
        assert_eq!(kept, Kept::Smaller(view.layout()));
        assert_eq!(view.layout().size, (1116, 42));
        // The next one is in its place.
        assert_eq!(view.hit(1, false), Some(Hit::Activate(3)));
        left.truncate(1);
        let kept = view.follow(left, |_| true);
        assert_eq!(kept, Kept::Smaller(view.layout()));
        assert_eq!(view.layout().size, (228, 42));
        assert_eq!(view.follow(Vec::new(), |_| true), Kept::Gone);
    }
}
