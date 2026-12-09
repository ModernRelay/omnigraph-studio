//! A Cards tab's layout (spec 048; first spec 035's gallery masonry): columns of one width, each
//! card as tall as it is, placed strictly in row order into the shortest column, the first of
//! equals. Cards of one height (every cover in a box of one shape, or no cover) so make a grid:
//! card `i` of `c` columns is in line `i ÷ c`, column `i mod c`. Cards whose covers take their
//! pictures' shapes make Gallery's masonry. A card is placed once its height is known and every
//! card before it is placed, so a placed card never moves when a later one is measured
//! (constitution V). A row may be decided to take no place at all (a card left out because its
//! row has no file): it takes no room, and later rows keep their order. Pure: no GPUI, no reads.
//! Lengths are in pixels.

use std::ops::Range;

/// The narrowest and tallest shapes a cover takes in its picture's shape, as height over
/// width: a panorama is not drawn as a sliver, nor a long screenshot as a column's whole height.
/// The picture is fitted inside.
pub const MIN_RATIO: f32 = 0.4;
pub const MAX_RATIO: f32 = 2.2;

/// One arrow key's move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Left,
    Right,
    Up,
    Down,
}

/// Where one card is: its column and its top, and how tall it is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub column: usize,
    pub top: f32,
    pub height: f32,
}

impl Place {
    pub fn bottom(&self) -> f32 {
        self.top + self.height
    }
}

/// What the next row takes: a card of a height, or no place at all.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fit {
    Card(f32),
    /// The row is left out: it takes no place and no room, and later rows keep their order.
    Skip,
}

/// How many columns `inner` pixels hold, cards at least `at_least` wide and `gap` apart, and
/// how wide each is grown to fill them: as many as fit, one when `inner` is narrower than a
/// card. A tab narrow enough for one column but wide enough for two of the smallest cards
/// (`smallest`) gets two of those (spec 035's rule for narrow windows).
pub fn columns_for(inner: f32, at_least: f32, smallest: f32, gap: f32) -> (usize, f32) {
    let inner = inner.max(0.);
    let fit = |edge: f32| (((inner + gap) / (edge + gap)).floor().max(1.)) as usize;
    let (columns, least) = match fit(at_least) {
        1 if inner >= 2. * smallest + gap => (2, smallest),
        columns => (columns, at_least),
    };
    let width = (inner - gap * (columns as f32 - 1.)) / columns as f32;
    // Never narrower than a card: one column in a tab narrower than a card runs past its edge.
    (columns, width.max(least))
}

/// The columns and what is placed in them, for one column count and width.
#[derive(Debug, Clone, PartialEq)]
pub struct Masonry {
    columns: usize,
    width: f32,
    gap: f32,
    /// By row: the first `places.len()` rows are decided, each placed or skipped.
    places: Vec<Option<Place>>,
    /// Each column's rows, top to bottom.
    by_column: Vec<Vec<usize>>,
    /// Where each column's next card goes.
    bottoms: Vec<f32>,
    /// How many rows were skipped since the last one placed.
    skip_run: usize,
}

impl Masonry {
    /// Empty columns: `columns` of `width`, `gap` apart and between cards.
    pub fn new(columns: usize, width: f32, gap: f32) -> Self {
        let columns = columns.max(1);
        Self {
            columns,
            width,
            gap,
            places: Vec::new(),
            by_column: vec![Vec::new(); columns],
            bottoms: vec![0.; columns],
            skip_run: 0,
        }
    }

    pub fn columns(&self) -> usize {
        self.columns
    }

    pub fn width(&self) -> f32 {
        self.width
    }

    /// Whether these columns are laid out as `columns` of `width`.
    pub fn fits(&self, columns: usize, width: f32) -> bool {
        self.columns == columns.max(1) && (self.width - width).abs() < 0.5
    }

    /// How many rows are decided, placed or skipped: rows `0..placed()`.
    pub fn placed(&self) -> usize {
        self.places.len()
    }

    pub fn place_of(&self, row: usize) -> Option<&Place> {
        self.places.get(row)?.as_ref()
    }

    /// How many of the decided rows were skipped.
    #[cfg(test)]
    pub fn skipped(&self) -> usize {
        self.places.iter().filter(|place| place.is_none()).count()
    }

    /// The first and the last row that has a place.
    pub fn first(&self) -> Option<usize> {
        self.by_column
            .iter()
            .filter_map(|column| column.first())
            .copied()
            .min()
    }

    pub fn last(&self) -> Option<usize> {
        self.by_column
            .iter()
            .filter_map(|column| column.last())
            .copied()
            .max()
    }

    /// Places the next row, a card `height` tall, in the shortest column (the first of equals).
    pub fn place(&mut self, height: f32) -> Place {
        let column = (0..self.columns)
            .min_by(|a, b| self.bottoms[*a].total_cmp(&self.bottoms[*b]))
            .unwrap_or(0);
        let place = Place {
            column,
            top: self.bottoms[column],
            height,
        };
        self.bottoms[column] = place.bottom() + self.gap;
        self.by_column[column].push(self.places.len());
        self.places.push(Some(place));
        self.skip_run = 0;
        place
    }

    /// Decides the next row to have no place.
    pub fn skip(&mut self) {
        self.places.push(None);
        self.skip_run += 1;
    }

    /// How many rows in a row, ending at the last one decided, were skipped.
    pub fn skip_run(&self) -> usize {
        self.skip_run
    }

    /// The nearest row after `row` that has a place, and the nearest before it.
    pub fn next_shown(&self, row: usize) -> Option<usize> {
        (row + 1..self.places.len()).find(|&r| self.places[r].is_some())
    }

    pub fn prev_shown(&self, row: usize) -> Option<usize> {
        (0..row.min(self.places.len()))
            .rev()
            .find(|&r| self.places[r].is_some())
    }

    fn at(&self, row: usize) -> &Place {
        self.places[row]
            .as_ref()
            .expect("a row in a column has a place")
    }

    /// Places rows from the next one on while their fits are known (`fit(row)`), up to `rows`;
    /// stops at the first row whose fit is not.
    pub fn place_known(&mut self, rows: usize, fit: impl Fn(usize) -> Option<Fit>) -> usize {
        let before = self.places.len();
        while self.places.len() < rows {
            match fit(self.places.len()) {
                None => break,
                Some(Fit::Card(height)) => {
                    self.place(height);
                }
                Some(Fit::Skip) => self.skip(),
            }
        }
        self.places.len() - before
    }

    /// The left edge of a column, inside the grid's edge `inset`.
    pub fn left(&self, column: usize, inset: f32) -> f32 {
        inset + column as f32 * (self.width + self.gap)
    }

    /// The bottom of the tallest column's last card.
    pub fn height(&self) -> f32 {
        self.by_column
            .iter()
            .filter_map(|column| column.last())
            .map(|&row| self.at(row).bottom())
            .fold(0., f32::max)
    }

    /// The bottom of the shortest column: where the next row goes.
    pub fn shortest(&self) -> f32 {
        self.bottoms.iter().copied().fold(f32::INFINITY, f32::min)
    }

    /// Where each column's next card would go.
    pub fn bottoms(&self) -> &[f32] {
        &self.bottoms
    }

    /// The rows whose cards meet `span`, in row order: a search in each column, so it costs
    /// what is shown, not what is placed.
    pub fn meeting(&self, span: Range<f32>) -> Vec<usize> {
        if span.end <= span.start {
            return Vec::new();
        }
        let mut rows: Vec<usize> = self
            .by_column
            .iter()
            .flat_map(|column| {
                let first = column.partition_point(|&row| self.at(row).bottom() <= span.start);
                column[first..]
                    .iter()
                    .copied()
                    .take_while(|&row| self.at(row).top < span.end)
            })
            .collect();
        rows.sort_unstable();
        rows
    }

    /// The card above or below `row` in its column (`by` −1 or 1).
    fn vertical(&self, row: usize, by: isize) -> Option<usize> {
        let place = self.place_of(row)?;
        let column = &self.by_column[place.column];
        let at = column.iter().position(|&r| r == row)?;
        let next = at.checked_add_signed(by)?;
        column.get(next).copied()
    }

    /// Where an arrow takes the cursor from the card of `row`: ← and → to the card before or
    /// after in row order, across the columns; ↑ and ↓ to the card above or below in its
    /// column. ↓ with no card below goes to the last card, when it is lower; at an edge the
    /// cursor stays. With cards of one height this is a grid's: ↓ onto a short last line goes
    /// to the last card.
    pub fn step(&self, row: usize, step: Step) -> Option<usize> {
        let from = self.place_of(row)?;
        Some(match step {
            Step::Left => self.prev_shown(row).unwrap_or(row),
            Step::Right => self.next_shown(row).unwrap_or(row),
            Step::Up => self.vertical(row, -1).unwrap_or(row),
            Step::Down => self
                .vertical(row, 1)
                .or_else(|| {
                    self.last()
                        .filter(|&last| self.at(last).top > from.top && last != row)
                })
                .unwrap_or(row),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three columns 100 wide, 10 apart.
    fn masonry() -> Masonry {
        Masonry::new(3, 100., 10.)
    }

    /// The columns fill the width: as many of at least the card's as fit, the gaps kept, and
    /// one when the width is narrower than a card; a width that holds two of the smallest
    /// cards and one of these holds two of the smallest.
    #[test]
    fn the_columns_fill_the_width() {
        let (columns, width) = columns_for(1168., 260., 180., 12.);
        assert_eq!(columns, 4);
        assert!((4. * width + 3. * 12. - 1168.).abs() < 0.01, "{width}");
        assert!(width >= 260.);
        // One short of a fifth column: four, each wider.
        assert_eq!(columns_for(1347., 260., 180., 12.).0, 4);
        assert_eq!(columns_for(1348., 260., 180., 12.).0, 5);
        // Narrower than two of the smallest: one column, as wide as the card at least.
        assert_eq!(columns_for(100., 260., 180., 12.), (1, 260.));
        // Room for two of the smallest but one of these: two of the smallest, grown.
        let (columns, width) = columns_for(400., 260., 180., 12.);
        assert_eq!(columns, 2);
        assert!((2. * width + 12. - 400.).abs() < 0.01 && width >= 180.);
    }

    /// Rows go in row order into the shortest column, the first of equals.
    #[test]
    fn rows_go_into_the_shortest_column_in_their_order() {
        let mut m = masonry();
        // Tall, square, wide: then the wide column is shortest, then the square one.
        for height in [220., 120., 70., 120., 120.] {
            m.place(height);
        }
        let columns: Vec<usize> = (0..5).map(|row| m.place_of(row).unwrap().column).collect();
        assert_eq!(columns, [0, 1, 2, 2, 1]);
        assert_eq!(m.place_of(0).unwrap().height, 220.);
        assert_eq!(m.place_of(3).unwrap().top, 80.);
        assert_eq!(m.height(), 250.);
    }

    /// Cards of one height are a grid: card `i` of `c` columns is in line `i ÷ c`, column
    /// `i mod c`, and the arrows go as a grid's: ← and → in row order across line ends, ↑ and ↓
    /// by a line, ↓ onto a short last line to the last card. What Cards' uniform grid (slice 1)
    /// did, card for card.
    #[test]
    fn cards_of_one_height_are_a_grid() {
        let mut m = masonry();
        for _ in 0..40 {
            m.place(80.);
        }
        for card in 0..40 {
            let place = m.place_of(card).unwrap();
            assert_eq!(place.column, card % 3);
            assert_eq!(place.top, (card / 3) as f32 * 90.);
            assert_eq!(m.left(place.column, 0.), (card % 3) as f32 * 110.);
        }
        // 8 cards: lines 0 1 2 / 3 4 5 / 6 7.
        let mut m = masonry();
        for _ in 0..8 {
            m.place(80.);
        }
        assert_eq!(m.height(), 3. * 80. + 2. * 10.);
        let step = |row, step| m.step(row, step).unwrap();
        assert_eq!(step(2, Step::Right), 3, "across a line's end");
        assert_eq!(step(3, Step::Left), 2, "and back");
        assert_eq!(step(0, Step::Left), 0);
        assert_eq!(step(7, Step::Right), 7);
        assert_eq!(step(4, Step::Up), 1);
        assert_eq!(step(1, Step::Up), 1, "nothing above the first line");
        assert_eq!(step(1, Step::Down), 4);
        assert_eq!(step(4, Step::Down), 7);
        assert_eq!(step(3, Step::Down), 6);
        assert_eq!(
            step(5, Step::Down),
            7,
            "no card below in the short last line: the last card"
        );
        assert_eq!(step(6, Step::Down), 6, "nothing below the last line");
        assert_eq!(step(7, Step::Down), 7);
        // One line: up and down stay.
        let mut line = masonry();
        for _ in 0..3 {
            line.place(80.);
        }
        assert_eq!(line.step(1, Step::Down), Some(1));
        assert_eq!(line.step(1, Step::Up), Some(1));
        // The lines meeting a span, from the span alone: the gaps meet none.
        let mut m = masonry();
        for _ in 0..100 {
            m.place(80.);
        }
        assert_eq!(m.meeting(0.0..50.), [0, 1, 2]);
        assert_eq!(m.meeting(80.0..180.), [3, 4, 5], "the gaps meet no line");
        assert!(m.meeting(85.0..88.).is_empty(), "inside a gap");
        assert!(m.meeting(5000.0..6000.).is_empty());
    }

    /// A placed card keeps its place when later heights arrive: placing stops at the first row
    /// whose height is unknown, and placing the rest leaves the earlier places as they were, the
    /// same as placing them all at once.
    #[test]
    fn a_placed_card_keeps_its_place_when_later_heights_arrive() {
        let heights = [150., 75., 100., 200., 60., 120., 90.];
        let mut known: Vec<Option<f32>> = heights.iter().map(|&s| Some(s)).collect();
        known[3] = None;
        let mut m = masonry();
        assert_eq!(
            m.place_known(heights.len(), |row| known[row].map(Fit::Card)),
            3
        );
        let early: Vec<Place> = (0..3).map(|row| *m.place_of(row).unwrap()).collect();
        assert_eq!(
            m.place_known(heights.len(), |row| known[row].map(Fit::Card)),
            0
        );
        known[3] = Some(heights[3]);
        assert_eq!(
            m.place_known(heights.len(), |row| known[row].map(Fit::Card)),
            4
        );
        for (row, place) in early.iter().enumerate() {
            assert_eq!(m.place_of(row), Some(place), "row {row} moved");
        }
        let mut all = masonry();
        all.place_known(heights.len(), |row| Some(Fit::Card(heights[row])));
        assert_eq!(m, all);
    }

    /// A skipped row takes no place and no room: the rows after it go where they would have
    /// gone had it never been in the set, and the arrows pass over it.
    #[test]
    fn a_skipped_row_takes_no_room_and_keeps_the_order() {
        let mut m = masonry();
        let fits = [
            Fit::Skip,
            Fit::Card(100.),
            Fit::Skip,
            Fit::Card(100.),
            Fit::Card(200.),
        ];
        assert_eq!(m.place_known(fits.len(), |row| Some(fits[row])), 5);
        assert_eq!(m.skipped(), 2);
        assert!(m.place_of(0).is_none() && m.place_of(2).is_none());
        let columns: Vec<usize> = [1, 3, 4]
            .iter()
            .map(|&r| m.place_of(r).unwrap().column)
            .collect();
        assert_eq!(columns, [0, 1, 2]);
        assert_eq!((m.first(), m.last()), (Some(1), Some(4)));
        assert_eq!(m.step(0, Step::Down), None, "a skipped row has no card");
        assert_eq!(m.step(1, Step::Right), Some(3), "past the skipped row");
        assert_eq!(m.step(3, Step::Left), Some(1));
        assert_eq!(m.meeting(0.0..10.), [1, 3, 4]);
        assert_eq!((m.next_shown(1), m.next_shown(4)), (Some(3), None));
        assert_eq!((m.prev_shown(3), m.prev_shown(1)), (Some(1), None));
        // The run counts back from the last row decided, and a placed card ends it.
        assert_eq!(m.skip_run(), 0);
        m.skip();
        m.skip();
        assert_eq!(m.skip_run(), 2);
        m.place(100.);
        assert_eq!(m.skip_run(), 0);
    }

    /// In columns of their own heights, ↑ and ↓ stay in a column and ← and → go in row order;
    /// ↓ at a column's foot goes to the last card when it is lower, else stays.
    #[test]
    fn the_arrows_move_within_columns_and_in_row_order() {
        let mut m = masonry();
        for height in [220., 120., 70., 120., 120.] {
            m.place(height);
        }
        // Columns: 0 holds row 0 (0..220); 1 rows 1 (0..120) and 4 (130..250); 2 rows 2
        // (0..70) and 3 (80..200).
        assert_eq!(m.step(1, Step::Down), Some(4));
        assert_eq!(m.step(4, Step::Up), Some(1));
        assert_eq!(m.step(0, Step::Up), Some(0));
        assert_eq!(
            m.step(0, Step::Right),
            Some(1),
            "row order, not the next column"
        );
        assert_eq!(m.step(2, Step::Right), Some(3));
        assert_eq!(m.step(3, Step::Left), Some(2));
        // Row 3 is the foot of its column; the last card (4, at 130) is lower: ↓ goes there.
        assert_eq!(m.step(3, Step::Down), Some(4));
        // Row 0 is a column's foot and the last card is lower too.
        assert_eq!(m.step(0, Step::Down), Some(4));
        assert_eq!(m.step(4, Step::Down), Some(4), "the last card stays");
    }
}
