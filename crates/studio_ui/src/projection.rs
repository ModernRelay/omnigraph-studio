//! Which rows and columns of an answer a view shows, and in what order (spec 063).
//!
//! A stored question's answer is held whole; a saved view arranges it locally: filters keep rows,
//! a sort orders them, a grouping gathers them under their value, and columns are hidden or
//! reordered. [`Projection::of`] is the one pure function for all of it. It reads the answer and
//! changes nothing in it, so a row keeps its index (its identity, for selection, copying, links
//! and nodes) whatever is shown, and every column stays addressable by its index even when it is
//! hidden. The query tab draws it, seeds its tree and canvas from it, and a branch's review counts
//! with it, so the three cannot disagree about which rows a view holds.
//!
//! Rules, each of which keeps an arrangement from saying more than it knows:
//!
//! - Filters, a sort and a grouping need the **whole** answer. Over a page or a cut answer they
//!   are not applied, and the projection says so ([`Issue::Partial`]); a column arrangement
//!   shows no rows, so it still applies.
//! - A filter that cannot be tested (its column left the answer, its operator is one only a
//!   server can evaluate, its value does not read as the column's type) is never dropped quietly,
//!   and never half-applied: **no** filter is applied while any one cannot be, every row is shown,
//!   and each reason is in [`Projection::issues`]. The same for a sort and a grouping on a column
//!   the answer lacks. What the person saved is left as it is.
//! - Sorting is stable: rows that compare equal keep the order the server gave. An empty cell
//!   sorts last in either direction.
//! - Nothing here reads the network or the clock.

use std::cmp::Ordering;

use serde_json::{Number, Value};
use studio_settings::{Arrangement, SavedFilter};

/// A comparison a filter can make against the answer's own rows. Its key is the one a table's
/// saved filter uses (`gq_language::FilterOp::key`, which a test in `query_editor` checks), so a
/// filter is one shape wherever it is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Contains,
    StartsWith,
    In,
    IsEmpty,
    IsNotEmpty,
}

impl Op {
    /// Every operator, in menu order.
    pub const ALL: [Op; 11] = [
        Op::Eq,
        Op::Ne,
        Op::Contains,
        Op::StartsWith,
        Op::In,
        Op::Lt,
        Op::Le,
        Op::Gt,
        Op::Ge,
        Op::IsEmpty,
        Op::IsNotEmpty,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Op::Eq => "eq",
            Op::Ne => "ne",
            Op::Lt => "lt",
            Op::Le => "le",
            Op::Gt => "gt",
            Op::Ge => "ge",
            Op::Contains => "contains",
            Op::StartsWith => "starts_with",
            Op::In => "in",
            Op::IsEmpty => "is_empty",
            Op::IsNotEmpty => "is_not_empty",
        }
    }

    pub fn from_key(key: &str) -> Option<Op> {
        Self::ALL.into_iter().find(|op| op.key() == key)
    }

    pub fn label(self) -> &'static str {
        match self {
            Op::Eq => "is",
            Op::Ne => "is not",
            Op::Lt => "less than",
            Op::Le => "at most",
            Op::Gt => "greater than",
            Op::Ge => "at least",
            Op::Contains => "contains",
            Op::StartsWith => "starts with",
            Op::In => "is one of",
            Op::IsEmpty => "is empty",
            Op::IsNotEmpty => "is not empty",
        }
    }

    /// Whether the person gives a value.
    pub fn takes_value(self) -> bool {
        !matches!(self, Op::IsEmpty | Op::IsNotEmpty)
    }

    /// Whether this operator can test a column of `kind`: the one rule the dialog offers its
    /// choices by, a saved filter is checked by and the review counts under. Emptiness reads any
    /// column; nothing else reads a column that mixes kinds, whose answer would turn on which
    /// cell was looked at first.
    pub fn allows(self, kind: Kind) -> bool {
        match self {
            Op::IsEmpty | Op::IsNotEmpty => true,
            Op::Eq | Op::Ne => kind != Kind::Mixed,
            Op::Lt | Op::Le | Op::Gt | Op::Ge => {
                matches!(kind, Kind::Number | Kind::Text | Kind::Unknown)
            }
            Op::Contains => matches!(kind, Kind::Text | Kind::Structured | Kind::Unknown),
            Op::StartsWith => matches!(kind, Kind::Text | Kind::Unknown),
            Op::In => matches!(kind, Kind::Number | Kind::Text | Kind::Unknown),
        }
    }

    /// The operators a column of `kind` is offered, in menu order.
    pub fn for_kind(kind: Kind) -> Vec<Op> {
        Op::ALL.into_iter().filter(|op| op.allows(kind)).collect()
    }
}

/// An answer's cells, by row and column index, as the projection reads them.
pub trait Cells {
    fn row_count(&self) -> usize;
    fn column_names(&self) -> &[String];
    /// The cell at `row`, `column`; a missing one reads as null.
    fn cell(&self, row: usize, column: usize) -> &Value;

    /// What `column` holds ([`Kind`]), over every cell. An answer that keeps it worked out
    /// answers from that; this reads the rows, stopping once the column is known to be mixed.
    fn kind(&self, column: usize) -> Kind {
        scan_kind(self, column)
    }
}

/// What a column holds, over **every** non-empty cell (so no row's place decides it): what a
/// filter may test it with ([`Op::allows`]) and how a sort reads it. One source of truth for the
/// arranging controls' choices, for validating a saved filter and for the review's counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Nothing but empty cells: tested as text, which truthfully matches nothing.
    Unknown,
    Number,
    Bool,
    Text,
    /// A list, an object or a whole node.
    Structured,
    /// More than one of the above: no test but emptiness says anything clear about it.
    Mixed,
}

impl Kind {
    /// The kind of a cell, `None` for an empty one (null, empty text or an empty list), which
    /// belongs to every kind of column.
    pub fn of_cell(value: &Value) -> Option<Kind> {
        if is_empty(value) {
            return None;
        }
        Some(match value {
            Value::Null => return None,
            Value::Number(_) => Kind::Number,
            Value::Bool(_) => Kind::Bool,
            Value::String(_) => Kind::Text,
            Value::Array(_) | Value::Object(_) => Kind::Structured,
        })
    }

    /// The kind of a column that holds a cell of `self` and one of `other`.
    pub fn merge(self, other: Kind) -> Kind {
        match (self, other) {
            (Kind::Unknown, kind) | (kind, Kind::Unknown) => kind,
            (a, b) if a == b => a,
            _ => Kind::Mixed,
        }
    }

    /// What the column holds, in words.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Unknown => "no values",
            Kind::Number => "numbers",
            Kind::Bool => "true or false values",
            Kind::Text => "text",
            Kind::Structured => "lists or nodes",
            Kind::Mixed => "more than one kind of value",
        }
    }
}

/// A reason an arrangement is not applied as saved, in words (constitution VII: an error says
/// what happened and what to do next).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Issue {
    /// A filter names a column this answer does not have.
    FilterColumn(String),
    /// A filter's operator is not one that can be tested here.
    FilterOperator { column: String, op: String },
    /// A filter's value does not read as the column's kind of value.
    FilterValue { column: String, why: String },
    /// The operator cannot test what the column holds ("contains" on numbers, anything but
    /// emptiness on a column of mixed kinds).
    FilterKind {
        column: String,
        op: &'static str,
        kind: Kind,
    },
    /// The sort is on a column this answer does not have.
    SortColumn(String),
    /// The grouping is on a column this answer does not have.
    GroupColumn(String),
    /// The answer is a page or was cut: it is not every row the question has.
    Partial { held: usize, of: Option<usize> },
}

impl Issue {
    /// Whether it stops the filters, all of them.
    pub fn stops_filters(&self) -> bool {
        matches!(
            self,
            Issue::FilterColumn(_)
                | Issue::FilterOperator { .. }
                | Issue::FilterValue { .. }
                | Issue::FilterKind { .. }
                | Issue::Partial { .. }
        )
    }

    /// What is wrong with one filter being written, as a sentence by itself: the reason
    /// without the "Filters not applied" it would be said under.
    pub fn why(&self) -> String {
        match self {
            Issue::FilterValue { why, .. } => {
                let mut chars = why.chars();
                let first = chars.next().map(|c| c.to_uppercase().to_string());
                format!("{}{}.", first.unwrap_or_default(), chars.as_str())
            }
            Issue::FilterKind { column, op, kind } => format!(
                "“{op}” cannot test “{column}”, which holds {}.",
                kind.label()
            ),
            other => other.words(),
        }
    }

    pub fn words(&self) -> String {
        match self {
            Issue::FilterColumn(column) => {
                format!(
                    "Filters not applied: this answer has no column “{column}”, which a filter tests."
                )
            }
            Issue::FilterOperator { column, op } => {
                format!(
                    "Filters not applied: the filter on “{column}” uses “{op}”, which cannot be tested here."
                )
            }
            Issue::FilterValue { column, why } => {
                format!("Filters not applied: the filter on “{column}” cannot be tested: {why}.")
            }
            Issue::FilterKind { column, op, kind } => format!(
                "Filters not applied: “{op}” cannot test “{column}”, which holds {}.",
                kind.label()
            ),
            Issue::SortColumn(column) => {
                format!("This answer has no column “{column}”, which the sort uses.")
            }
            Issue::GroupColumn(column) => {
                format!("This answer has no column “{column}”, which the grouping uses.")
            }
            Issue::Partial { held, of: Some(of) } => format!(
                "This answer holds {held} of {of} rows, so rows cannot be filtered, sorted or \
                 grouped."
            ),
            Issue::Partial { held, of: None } => format!(
                "This answer is a page of {held} rows, so rows cannot be filtered, sorted or \
                 grouped."
            ),
        }
    }
}

/// One line of the rows as drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line {
    /// A row, by its index in the answer, and its place among the rows shown (from 0).
    Row { row: usize, ordinal: usize },
    /// The head of a group: the answer's first row of it, whose cell is the group's value, and
    /// how many rows the group holds.
    Group { first: usize, count: usize },
}

/// Which rows and columns of an answer are shown, and in what order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Projection {
    /// The rows the answer holds.
    pub total: usize,
    /// The rows shown, by their index in the answer, in the order shown.
    pub rows: Vec<usize>,
    /// The columns shown, by their index in the answer, in the order shown.
    pub columns: Vec<usize>,
    /// What is drawn: rows, with the head of each group when grouped.
    pub lines: Vec<Line>,
    /// Filters were applied.
    pub filtered: bool,
    pub sorted: bool,
    /// The column index rows are grouped by.
    pub grouped: Option<usize>,
    /// Why part of the arrangement is not applied. Empty when it all is.
    pub issues: Vec<Issue>,
    /// The place of each answer row among [`Self::rows`], or [`NONE`] when it is not shown.
    place: Vec<u32>,
    /// The line of each answer row, kept only when grouped (else a row's line is its place).
    line_of: Vec<u32>,
}

const NONE: u32 = u32::MAX;

impl Projection {
    /// Every row in the order read, every column in the order read.
    pub fn plain(rows: usize, columns: usize) -> Self {
        let rows_shown: Vec<usize> = (0..rows).collect();
        Self {
            total: rows,
            lines: rows_shown
                .iter()
                .map(|&row| Line::Row { row, ordinal: row })
                .collect(),
            place: (0..rows as u32).collect(),
            rows: rows_shown,
            columns: (0..columns).collect(),
            filtered: false,
            sorted: false,
            grouped: None,
            issues: Vec::new(),
            line_of: Vec::new(),
        }
    }

    /// Arranges `cells` as `arrangement` says. `whole` is whether the answer holds every row the
    /// question has: with it false, `held` of `of` rows say how much it holds, and no filter,
    /// sort or grouping is applied.
    pub fn of(cells: &impl Cells, arrangement: &Arrangement, whole: Whole) -> Projection {
        let names = cells.column_names();
        let total = cells.row_count();
        let mut out = Projection::plain(total, names.len());
        out.columns = shown_columns(names, arrangement);
        if !arrangement.touches_rows() {
            return out;
        }
        if let Whole::No { of } = whole {
            out.issues.push(Issue::Partial { held: total, of });
            return out;
        }
        let find = |name: &str| names.iter().position(|column| column == name);
        let mut rows: Vec<usize> = (0..total).collect();

        // Filters: all or none, so what is shown is never a half of what was asked.
        let mut tests = Vec::new();
        let mut issues = Vec::new();
        for filter in &arrangement.filters {
            match prepare(cells, filter, find(&filter.property)) {
                Ok(test) => tests.push(test),
                Err(issue) => issues.push(issue),
            }
        }
        if issues.is_empty() {
            if !tests.is_empty() {
                rows.retain(|&row| {
                    tests
                        .iter()
                        .all(|test| test.holds(cells.cell(row, test.column)))
                });
                out.filtered = true;
            }
        } else {
            out.issues.append(&mut issues);
        }

        if let Some(sort) = &arrangement.sort {
            match find(&sort.property) {
                Some(column) => {
                    sort_rows(cells, &mut rows, column, sort.descending);
                    out.sorted = true;
                }
                None => out.issues.push(Issue::SortColumn(sort.property.clone())),
            }
        }

        let mut lines = None;
        if let Some(group) = &arrangement.group_by {
            match find(group) {
                Some(column) => {
                    lines = Some(group_rows(cells, &mut rows, column));
                    out.grouped = Some(column);
                }
                None => out.issues.push(Issue::GroupColumn(group.clone())),
            }
        }

        out.place = vec![NONE; total];
        for (at, &row) in rows.iter().enumerate() {
            out.place[row] = at as u32;
        }
        out.lines = match lines {
            Some(heads) => {
                out.line_of = vec![NONE; total];
                let mut lines = Vec::with_capacity(rows.len() + heads.len());
                for (start, count) in heads {
                    lines.push(Line::Group {
                        first: rows[start],
                        count,
                    });
                    for at in start..start + count {
                        out.line_of[rows[at]] = lines.len() as u32;
                        lines.push(Line::Row {
                            row: rows[at],
                            ordinal: at,
                        });
                    }
                }
                lines
            }
            None => rows
                .iter()
                .enumerate()
                .map(|(ordinal, &row)| Line::Row { row, ordinal })
                .collect(),
        };
        out.rows = rows;
        out
    }

    /// The rows shown.
    pub fn shown(&self) -> usize {
        self.rows.len()
    }

    /// Whether any row was left out, whatever the reason.
    pub fn narrowed(&self) -> bool {
        self.rows.len() != self.total
    }

    /// Whether the answer's row `row` is shown.
    pub fn shows_row(&self, row: usize) -> bool {
        self.place.get(row).is_some_and(|at| *at != NONE)
    }

    /// Whether the answer's column `column` is shown.
    pub fn shows_column(&self, column: usize) -> bool {
        self.columns.contains(&column)
    }

    /// Where the answer's row `row` stands among the rows shown.
    pub fn place_of(&self, row: usize) -> Option<usize> {
        self.place
            .get(row)
            .copied()
            .filter(|at| *at != NONE)
            .map(|at| at as usize)
    }

    /// The line the answer's row `row` is drawn on.
    pub fn line_of_row(&self, row: usize) -> Option<usize> {
        let at = self.place_of(row)?;
        Some(if self.line_of.is_empty() {
            at
        } else {
            self.line_of[row] as usize
        })
    }

    /// Where the answer's column `column` stands among the columns shown.
    pub fn column_place(&self, column: usize) -> Option<usize> {
        self.columns.iter().position(|shown| *shown == column)
    }

    /// The row `by` places from `row` among the rows shown, kept within them; with no `row`
    /// (nothing selected, or its row filtered out), the first shown for a step down and the
    /// last for a step up.
    pub fn step_row(&self, row: Option<usize>, by: isize) -> Option<usize> {
        let last = self.rows.len().checked_sub(1)? as isize;
        let at = match row.and_then(|row| self.place_of(row)) {
            Some(at) => (at as isize + by).clamp(0, last),
            None if by < 0 => last,
            None => 0,
        };
        self.rows.get(at as usize).copied()
    }

    /// The column `by` places from `column` among the columns shown, kept within them.
    pub fn step_column(&self, column: Option<usize>, by: isize) -> Option<usize> {
        let last = self.columns.len().checked_sub(1)? as isize;
        let at = match column.and_then(|column| self.column_place(column)) {
            Some(at) => (at as isize + by).clamp(0, last),
            None if by < 0 => last,
            None => 0,
        };
        self.columns.get(at as usize).copied()
    }

    /// Whether anything of the arrangement changes what is drawn: a row left out, an order, a
    /// grouping or a column hidden or moved.
    pub fn arranges(&self, columns: usize) -> bool {
        self.narrowed()
            || self.sorted
            || self.grouped.is_some()
            || self.columns != (0..columns).collect::<Vec<_>>()
    }
}

/// Whether an answer holds every row its question has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Whole {
    Yes,
    /// A page, or a cut: `of` is how many rows there are when known.
    No {
        of: Option<usize>,
    },
}

impl Whole {
    /// `Yes` when the server counted exactly the rows held and there is no next page.
    pub fn from_counts(held: usize, counted: i64, more: bool) -> Whole {
        if !more && usize::try_from(counted).is_ok_and(|counted| counted == held) {
            Whole::Yes
        } else {
            Whole::No {
                of: usize::try_from(counted)
                    .ok()
                    .filter(|counted| *counted > held),
            }
        }
    }
}

/// The columns shown, in order: those `order` names that the answer has, in its order, then the
/// others in the order read (so a column a newer question returns appears, at the end), less
/// those `hidden` names. A name the answer lacks is skipped, and kept where it is saved.
fn shown_columns(names: &[String], arrangement: &Arrangement) -> Vec<usize> {
    let mut seen = vec![false; names.len()];
    let mut columns = Vec::with_capacity(names.len());
    for name in &arrangement.order {
        for (at, column) in names.iter().enumerate() {
            if column == name && !seen[at] {
                seen[at] = true;
                columns.push(at);
            }
        }
    }
    columns.extend((0..names.len()).filter(|at| !seen[*at]));
    columns.retain(|at| !arrangement.hidden.contains(&names[*at]));
    columns
}

/// The order a column list is saved in: what [`shown_columns`] shows, then what is hidden.
/// Saving the full order, not only a moved column, keeps a view's columns where the person
/// left them when the question later returns another.
pub fn column_order(names: &[String], arrangement: &Arrangement) -> Vec<String> {
    let mut all = Arrangement {
        hidden: Vec::new(),
        ..arrangement.clone()
    };
    all.order = arrangement.order.clone();
    shown_columns(names, &all)
        .into_iter()
        .map(|at| names[at].clone())
        .collect()
}

/// One filter ready to test: its column and what a cell there must be.
struct Test {
    column: usize,
    check: Check,
}

enum Check {
    Empty(bool),
    Number(Op, Number),
    Numbers(Vec<Number>),
    Bool(Op, bool),
    Text(Op, String),
    Texts(Vec<String>),
}

fn prepare(cells: &impl Cells, filter: &SavedFilter, column: Option<usize>) -> Result<Test, Issue> {
    let name = filter.property.clone();
    let Some(column) = column else {
        return Err(Issue::FilterColumn(name));
    };
    let Some(op) = Op::from_key(&filter.op) else {
        return Err(Issue::FilterOperator {
            column: name,
            op: filter.op.clone(),
        });
    };
    let bad = |why: String| Issue::FilterValue {
        column: name.clone(),
        why,
    };
    let test = |check| Ok(Test { column, check });
    if !op.takes_value() {
        return test(Check::Empty(op == Op::IsEmpty));
    }
    let kind = cells.kind(column);
    if !op.allows(kind) {
        return Err(Issue::FilterKind {
            column: name,
            op: op.label(),
            kind,
        });
    }
    let words = |value: &Value| -> Vec<Value> {
        match value {
            Value::Array(items) => items.clone(),
            Value::String(text) => text
                .split(',')
                .map(|item| Value::String(item.trim().to_owned()))
                .filter(|item| item.as_str() != Some(""))
                .collect(),
            other => vec![other.clone()],
        }
    };
    if kind == Kind::Number {
        let number = |value: &Value| match value {
            Value::Number(number) => Some(number.clone()),
            Value::String(text) => text.trim().parse::<Number>().ok(),
            _ => None,
        };
        if op == Op::In {
            let numbers: Option<Vec<Number>> = words(&filter.value).iter().map(number).collect();
            return match numbers {
                Some(numbers) if !numbers.is_empty() => test(Check::Numbers(numbers)),
                _ => Err(bad("the list holds a value that is not a number".to_owned())),
            };
        }
        return match number(&filter.value) {
            Some(number) => test(Check::Number(op, number)),
            None => Err(bad("the value is not a number".to_owned())),
        };
    }
    if kind == Kind::Bool {
        let truth = |value: &Value| match value {
            Value::Bool(truth) => Some(*truth),
            Value::String(text) => match text.trim().to_ascii_lowercase().as_str() {
                "true" | "yes" => Some(true),
                "false" | "no" => Some(false),
                _ => None,
            },
            _ => None,
        };
        return match truth(&filter.value) {
            Some(truth) => test(Check::Bool(op, truth)),
            None => Err(bad("the value is not true or false".to_owned())),
        };
    }
    let text = |value: &Value| match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => crate::value_text(other),
    };
    if op == Op::In {
        let texts: Vec<String> = words(&filter.value).iter().map(text).collect();
        return if texts.is_empty() {
            Err(bad("the list is empty".to_owned()))
        } else {
            test(Check::Texts(texts))
        };
    }
    test(Check::Text(op, text(&filter.value)))
}

/// Whether `filter` can be tested against `cells` as it stands: its column is there, its
/// operator is one that reads that column's kind, and its value reads as that kind of value.
/// What a filter being written is checked by before it is added, so what the person adds is
/// what the tab then applies.
pub fn check_filter(cells: &impl Cells, filter: &SavedFilter) -> Result<(), Issue> {
    let column = cells
        .column_names()
        .iter()
        .position(|name| *name == filter.property);
    prepare(cells, filter, column).map(|_| ())
}

impl Test {
    fn holds(&self, cell: &Value) -> bool {
        let empty = is_empty(cell);
        match &self.check {
            Check::Empty(want) => empty == *want,
            // An empty cell is not equal to anything, so "is not" keeps it; nothing else holds.
            Check::Number(op, _) | Check::Bool(op, _) | Check::Text(op, _) if empty => {
                *op == Op::Ne
            }
            Check::Numbers(_) | Check::Texts(_) if empty => false,
            Check::Number(op, operand) => match cell {
                Value::Number(number) => {
                    let order = compare_numbers(number, operand);
                    match op {
                        Op::Eq => order == Ordering::Equal,
                        Op::Ne => order != Ordering::Equal,
                        Op::Lt => order == Ordering::Less,
                        Op::Le => order != Ordering::Greater,
                        Op::Gt => order == Ordering::Greater,
                        Op::Ge => order != Ordering::Less,
                        _ => false,
                    }
                }
                _ => *op == Op::Ne,
            },
            Check::Numbers(operands) => match cell {
                Value::Number(number) => operands
                    .iter()
                    .any(|operand| compare_numbers(number, operand) == Ordering::Equal),
                _ => false,
            },
            Check::Bool(op, operand) => match cell {
                Value::Bool(truth) => (truth == operand) == (*op == Op::Eq),
                _ => *op == Op::Ne,
            },
            Check::Text(op, operand) => {
                let shown = cell_text(cell);
                match op {
                    Op::Eq => shown == *operand,
                    Op::Ne => shown != *operand,
                    Op::Contains => shown.to_lowercase().contains(&operand.to_lowercase()),
                    Op::StartsWith => shown.to_lowercase().starts_with(&operand.to_lowercase()),
                    Op::Lt => shown.as_str() < operand.as_str(),
                    Op::Le => shown.as_str() <= operand.as_str(),
                    Op::Gt => shown.as_str() > operand.as_str(),
                    Op::Ge => shown.as_str() >= operand.as_str(),
                    _ => false,
                }
            }
            Check::Texts(operands) => {
                let shown = cell_text(cell);
                operands.contains(&shown)
            }
        }
    }
}

/// A cell the way a filter and a sort read it: text as it is, anything else as the grid shows
/// it. (A number in a text column reads as the digits it was sent as.)
fn cell_text(cell: &Value) -> String {
    match cell {
        Value::String(text) => text.clone(),
        other => crate::value_text(other),
    }
}

/// A cell with nothing in it: null, an empty text or an empty list.
pub fn is_empty(cell: &Value) -> bool {
    match cell {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        _ => false,
    }
}

/// A JSON number as it is: an integer of any width JSON holds (`i64` or `u64`, held as `i128`),
/// or a float.
enum Exact {
    Int(i128),
    Float(f64),
}

fn exact(number: &Number) -> Exact {
    if let Some(int) = number.as_i64() {
        Exact::Int(int.into())
    } else if let Some(int) = number.as_u64() {
        Exact::Int(int.into())
    } else {
        Exact::Float(number.as_f64().unwrap_or(0.0))
    }
}

/// `int` against `float`, by the value each stands for, never by rounding one to the other's
/// type: so a comparison of integers past 2^53 and floats is exact and, with the others,
/// transitive. (JSON holds no NaN or infinity.)
fn int_against_float(int: i128, float: f64) -> Ordering {
    // Past ±2^127 a float is beyond every integer held here.
    if float >= 1.7e38 {
        return Ordering::Less;
    }
    if float <= -1.7e38 {
        return Ordering::Greater;
    }
    let whole = float.trunc();
    // `whole` is an integer-valued float inside i128's range, so the cast is exact.
    match int.cmp(&(whole as i128)) {
        Ordering::Equal => 0.0_f64
            .partial_cmp(&(float - whole))
            .unwrap_or(Ordering::Equal),
        order => order,
    }
}

/// The order of two JSON numbers by value, exact across integers and floats of any width.
fn compare_numbers(a: &Number, b: &Number) -> Ordering {
    match (exact(a), exact(b)) {
        (Exact::Int(a), Exact::Int(b)) => a.cmp(&b),
        (Exact::Float(a), Exact::Float(b)) => a.partial_cmp(&b).unwrap_or(Ordering::Equal),
        (Exact::Int(a), Exact::Float(b)) => int_against_float(a, b),
        (Exact::Float(a), Exact::Int(b)) => int_against_float(b, a).reverse(),
    }
}

/// What a cell sorts by. Empty cells come last, then values of one kind by their order, kinds
/// apart in a fixed order (numbers, text, true or false, anything else), so a mixed column still
/// sorts the same way every time.
enum Key {
    Number(Number),
    Text(String, String),
    Bool(bool),
    Other(String),
    Empty,
}

impl Key {
    fn of(cell: &Value) -> Key {
        if is_empty(cell) {
            return Key::Empty;
        }
        match cell {
            Value::Number(number) => Key::Number(number.clone()),
            Value::String(text) => Key::Text(text.to_lowercase(), text.clone()),
            Value::Bool(truth) => Key::Bool(*truth),
            other => Key::Other(crate::value_text(other)),
        }
    }

    fn rank(&self) -> u8 {
        match self {
            Key::Number(_) => 0,
            Key::Text(..) => 1,
            Key::Bool(_) => 2,
            Key::Other(_) => 3,
            Key::Empty => 4,
        }
    }

    fn cmp(&self, other: &Key) -> Ordering {
        match (self, other) {
            (Key::Number(a), Key::Number(b)) => compare_numbers(a, b),
            (Key::Text(a, raw_a), Key::Text(b, raw_b)) => a.cmp(b).then_with(|| raw_a.cmp(raw_b)),
            (Key::Bool(a), Key::Bool(b)) => a.cmp(b),
            (Key::Other(a), Key::Other(b)) => a.cmp(b),
            _ => self.rank().cmp(&other.rank()),
        }
    }
}

/// Orders `rows` by `column`, ties in the order they came.
fn sort_rows(cells: &impl Cells, rows: &mut [usize], column: usize, descending: bool) {
    let keys: Vec<Key> = (0..cells.row_count())
        .map(|row| Key::of(cells.cell(row, column)))
        .collect();
    rows.sort_by(|&a, &b| {
        let (a, b) = (&keys[a], &keys[b]);
        match (matches!(a, Key::Empty), matches!(b, Key::Empty)) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) if descending => b.cmp(a),
            (false, false) => a.cmp(b),
        }
    });
}

/// Gathers `rows` by `column`'s value, groups in the value's order (empty last), rows within a
/// group in the order they were. Returns each group's start and size in `rows`.
fn group_rows(cells: &impl Cells, rows: &mut [usize], column: usize) -> Vec<(usize, usize)> {
    let keys: Vec<Key> = (0..cells.row_count())
        .map(|row| Key::of(cells.cell(row, column)))
        .collect();
    rows.sort_by(|&a, &b| keys[a].cmp(&keys[b]));
    let mut groups: Vec<(usize, usize)> = Vec::new();
    for (at, &row) in rows.iter().enumerate() {
        match groups.last_mut() {
            Some((start, count)) if keys[rows[*start]].cmp(&keys[row]) == Ordering::Equal => {
                *count += 1;
            }
            _ => groups.push((at, 1)),
        }
    }
    groups
}

/// What `column` holds, read from every cell, stopping once it is known to be mixed.
pub fn scan_kind(cells: &(impl Cells + ?Sized), column: usize) -> Kind {
    let mut kind = Kind::Unknown;
    for row in 0..cells.row_count() {
        if let Some(cell) = Kind::of_cell(cells.cell(row, column)) {
            kind = kind.merge(cell);
            if kind == Kind::Mixed {
                break;
            }
        }
    }
    kind
}

/// An answer's rows as objects keyed by column name, as a read returns them.
pub struct Objects<'a> {
    pub columns: &'a [String],
    pub rows: &'a [Value],
}

impl Cells for Objects<'_> {
    fn row_count(&self) -> usize {
        self.rows.len()
    }

    fn column_names(&self) -> &[String] {
        self.columns
    }

    fn cell(&self, row: usize, column: usize) -> &Value {
        static NULL: Value = Value::Null;
        self.columns
            .get(column)
            .and_then(|name| self.rows.get(row)?.get(name))
            .unwrap_or(&NULL)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use studio_settings::SavedSort;

    struct Table {
        columns: Vec<String>,
        rows: Vec<Vec<Value>>,
    }

    impl Cells for Table {
        fn row_count(&self) -> usize {
            self.rows.len()
        }
        fn column_names(&self) -> &[String] {
            &self.columns
        }
        fn cell(&self, row: usize, column: usize) -> &Value {
            static NULL: Value = Value::Null;
            self.rows
                .get(row)
                .and_then(|row| row.get(column))
                .unwrap_or(&NULL)
        }
    }

    /// A filter is checked as it will be applied, before it is added: its column, its operator
    /// against the column's kind, and its value; and what is wrong is a sentence on its own.
    #[test]
    fn a_filter_being_written_is_checked_as_it_will_be_applied() {
        let table = tasks();
        let filter = |property: &str, op: &str, value: Value| SavedFilter {
            property: property.into(),
            op: op.into(),
            value,
        };
        assert_eq!(
            check_filter(&table, &filter("points", "ge", json!("3"))),
            Ok(())
        );
        let bad = check_filter(&table, &filter("points", "ge", json!("many"))).unwrap_err();
        assert_eq!(bad.why(), "The value is not a number.");
        let kind = check_filter(&table, &filter("points", "contains", json!("1"))).unwrap_err();
        assert!(kind.why().contains("holds numbers"), "{}", kind.why());
        assert!(!kind.why().starts_with("Filters not applied"));
        let gone = check_filter(&table, &filter("nope", "eq", json!("x"))).unwrap_err();
        assert!(matches!(gone, Issue::FilterColumn(_)));
        assert_eq!(
            check_filter(&table, &filter("points", "is_empty", Value::Null)),
            Ok(())
        );
    }

    /// slug, status, points, done, tags
    fn tasks() -> Table {
        Table {
            columns: ["slug", "status", "points", "done", "tags"]
                .map(String::from)
                .to_vec(),
            rows: vec![
                vec![
                    json!("t-1"),
                    json!("open"),
                    json!(5),
                    json!(false),
                    json!(["a"]),
                ],
                vec![
                    json!("t-2"),
                    json!("Done"),
                    json!(13),
                    json!(true),
                    json!([]),
                ],
                vec![
                    json!("t-3"),
                    Value::Null,
                    json!(2),
                    json!(false),
                    json!(["a", "b"]),
                ],
                vec![
                    json!("t-4"),
                    json!("open"),
                    json!(5),
                    json!(false),
                    Value::Null,
                ],
                vec![
                    json!("t-5"),
                    json!("blocked"),
                    Value::Null,
                    json!(true),
                    json!(["b"]),
                ],
            ],
        }
    }

    fn filter(property: &str, op: Op, value: Value) -> SavedFilter {
        SavedFilter {
            property: property.to_owned(),
            op: op.key().to_owned(),
            value,
        }
    }

    fn with(filters: Vec<SavedFilter>) -> Arrangement {
        Arrangement {
            filters,
            ..Arrangement::default()
        }
    }

    fn project(table: &Table, arrangement: &Arrangement) -> Projection {
        Projection::of(table, arrangement, Whole::Yes)
    }

    #[test]
    fn nothing_arranged_shows_everything_as_read() {
        let table = tasks();
        let projection = project(&table, &Arrangement::default());
        assert_eq!(projection.rows, vec![0, 1, 2, 3, 4]);
        assert_eq!(projection.columns, vec![0, 1, 2, 3, 4]);
        assert!(projection.issues.is_empty() && !projection.arranges(5));
    }

    #[test]
    fn filters_keep_rows_by_index_and_compare_by_kind() {
        let table = tasks();
        let rows = |filters| project(&table, &with(filters)).rows;
        assert_eq!(
            rows(vec![filter("status", Op::Eq, json!("open"))]),
            vec![0, 3]
        );
        // "is not" keeps the row with no status, which is not equal to it.
        assert_eq!(
            rows(vec![filter("status", Op::Ne, json!("open"))]),
            vec![1, 2, 4]
        );
        // A typed "5" compares as the number the column holds; 13 is not "less than 5" as text.
        assert_eq!(rows(vec![filter("points", Op::Lt, json!("5"))]), vec![2]);
        assert_eq!(
            rows(vec![filter("points", Op::Ge, json!(5))]),
            vec![0, 1, 3]
        );
        assert_eq!(
            rows(vec![filter("status", Op::Contains, json!("ON"))]),
            vec![1]
        );
        assert_eq!(
            rows(vec![filter("status", Op::StartsWith, json!("bl"))]),
            vec![4]
        );
        assert_eq!(
            rows(vec![filter("status", Op::In, json!("open, blocked"))]),
            vec![0, 3, 4]
        );
        assert_eq!(
            rows(vec![filter("points", Op::In, json!("2,13"))]),
            vec![1, 2]
        );
        assert_eq!(
            rows(vec![filter("status", Op::IsEmpty, Value::Null)]),
            vec![2]
        );
        assert_eq!(
            rows(vec![filter("tags", Op::IsEmpty, Value::Null)]),
            vec![1, 3]
        );
        assert_eq!(
            rows(vec![filter("done", Op::Eq, json!("true"))]),
            vec![1, 4]
        );
        // Every filter must hold.
        assert_eq!(
            rows(vec![
                filter("status", Op::Eq, json!("open")),
                filter("points", Op::Gt, json!(2)),
            ]),
            vec![0, 3]
        );
        assert!(rows(vec![filter("status", Op::Eq, json!("nothing"))]).is_empty());
    }

    #[test]
    fn a_filter_that_cannot_be_tested_applies_no_filter_and_says_why() {
        let table = tasks();
        let broken = [
            (filter("owner", Op::Eq, json!("x")), "no column"),
            (filter("points", Op::Gt, json!("many")), "not a number"),
            (filter("done", Op::Eq, json!("maybe")), "true or false"),
            (filter("done", Op::Lt, json!(true)), "true or false"),
            (
                SavedFilter {
                    property: "status".into(),
                    op: "search".into(),
                    value: json!("x"),
                },
                "cannot be tested",
            ),
        ];
        for (broken, words) in broken {
            // One good filter beside it: not half applied.
            let projection = project(
                &table,
                &with(vec![filter("status", Op::Eq, json!("open")), broken]),
            );
            assert_eq!(projection.rows, vec![0, 1, 2, 3, 4], "{words}");
            assert!(!projection.filtered);
            assert_eq!(projection.issues.len(), 1);
            assert!(projection.issues[0].words().contains(words), "{words}");
            assert!(projection.issues[0].stops_filters());
        }
    }

    #[test]
    fn a_partial_answer_is_not_filtered_sorted_or_grouped() {
        let table = tasks();
        let arrangement = Arrangement {
            filters: vec![filter("status", Op::Eq, json!("open"))],
            sort: Some(SavedSort {
                property: "points".into(),
                descending: true,
            }),
            hidden: vec!["tags".into()],
            ..Arrangement::default()
        };
        let projection = Projection::of(&table, &arrangement, Whole::No { of: Some(12) });
        assert_eq!(projection.rows, vec![0, 1, 2, 3, 4]);
        assert!(!projection.filtered && !projection.sorted);
        assert_eq!(
            projection.issues,
            vec![Issue::Partial {
                held: 5,
                of: Some(12)
            }]
        );
        // Columns are not rows: they still apply.
        assert_eq!(projection.columns, vec![0, 1, 2, 3]);
        // And with nothing to apply to rows, a partial answer has nothing to say.
        let columns_only = Arrangement {
            hidden: vec!["tags".into()],
            ..Arrangement::default()
        };
        assert!(
            Projection::of(&table, &columns_only, Whole::No { of: None })
                .issues
                .is_empty()
        );
    }

    #[test]
    fn whole_is_the_rows_the_server_counted_with_no_next_page() {
        assert_eq!(Whole::from_counts(5, 5, false), Whole::Yes);
        assert_eq!(Whole::from_counts(5, 12, false), Whole::No { of: Some(12) });
        assert_eq!(Whole::from_counts(5, 5, true), Whole::No { of: None });
        assert_eq!(Whole::from_counts(5, 3, false), Whole::No { of: None });
    }

    #[test]
    fn sorting_is_stable_numeric_and_puts_empty_cells_last_either_way() {
        let table = tasks();
        let sorted = |column: &str, descending| {
            project(
                &table,
                &Arrangement {
                    sort: Some(SavedSort {
                        property: column.into(),
                        descending,
                    }),
                    ..Arrangement::default()
                },
            )
            .rows
        };
        // 2, 5, 5, 13, then the empty one; the two 5s keep the order read.
        assert_eq!(sorted("points", false), vec![2, 0, 3, 1, 4]);
        assert_eq!(sorted("points", true), vec![1, 0, 3, 2, 4]);
        // Text ignores case: blocked, Done, open, open, then the empty one.
        assert_eq!(sorted("status", false), vec![4, 1, 0, 3, 2]);
        assert_eq!(sorted("status", true), vec![0, 3, 1, 4, 2]);
    }

    #[test]
    fn big_integers_sort_and_compare_exactly() {
        let big = i64::MAX;
        let table = Table {
            columns: vec!["n".into()],
            rows: vec![vec![json!(big - 1)], vec![json!(big)], vec![json!(big - 2)]],
        };
        let sorted = project(
            &table,
            &Arrangement {
                sort: Some(SavedSort {
                    property: "n".into(),
                    descending: false,
                }),
                ..Arrangement::default()
            },
        );
        assert_eq!(sorted.rows, vec![2, 0, 1]);
        let only = project(
            &table,
            &with(vec![filter("n", Op::Eq, json!(big.to_string()))]),
        );
        assert_eq!(only.rows, vec![1]);
    }

    #[test]
    fn grouping_gathers_rows_under_their_value_and_keeps_their_order() {
        let table = tasks();
        let projection = project(
            &table,
            &Arrangement {
                group_by: Some("status".into()),
                ..Arrangement::default()
            },
        );
        // blocked(4) · Done(1) · open(0, 3) · empty(2)
        assert_eq!(projection.rows, vec![4, 1, 0, 3, 2]);
        assert_eq!(projection.grouped, Some(1));
        let heads: Vec<_> = projection
            .lines
            .iter()
            .filter_map(|line| match line {
                Line::Group { first, count } => Some((*first, *count)),
                _ => None,
            })
            .collect();
        assert_eq!(heads, vec![(4, 1), (1, 1), (0, 2), (2, 1)]);
        assert_eq!(projection.lines.len(), 5 + 4);
        // A row's line counts the heads before it; the rows keep their own index.
        assert_eq!(projection.line_of_row(0), Some(5));
        assert_eq!(projection.line_of_row(2), Some(8));
        assert_eq!(projection.place_of(3), Some(3));
    }

    #[test]
    fn filter_sort_and_group_compose_in_that_order() {
        let table = tasks();
        let projection = project(
            &table,
            &Arrangement {
                filters: vec![filter("points", Op::Ge, json!(5))],
                sort: Some(SavedSort {
                    property: "points".into(),
                    descending: true,
                }),
                group_by: Some("done".into()),
                ..Arrangement::default()
            },
        );
        // false: 5, 5 (rows 0, 3) · true: 13 (row 1)
        assert_eq!(projection.rows, vec![0, 3, 1]);
        assert!(projection.filtered && projection.sorted);
        assert_eq!(projection.shown(), 3);
        assert!(projection.narrowed());
    }

    #[test]
    fn a_sort_or_grouping_on_a_missing_column_is_said_and_the_rest_applies() {
        let table = tasks();
        let projection = project(
            &table,
            &Arrangement {
                filters: vec![filter("status", Op::Eq, json!("open"))],
                sort: Some(SavedSort {
                    property: "owner".into(),
                    descending: false,
                }),
                group_by: Some("team".into()),
                ..Arrangement::default()
            },
        );
        assert_eq!(projection.rows, vec![0, 3]);
        assert_eq!(
            projection.issues,
            vec![
                Issue::SortColumn("owner".into()),
                Issue::GroupColumn("team".into())
            ]
        );
        assert!(!projection.sorted && projection.grouped.is_none());
    }

    #[test]
    fn columns_hide_and_reorder_without_losing_the_rest() {
        let table = tasks();
        let arrangement = Arrangement {
            hidden: vec!["status".into(), "gone".into()],
            order: vec!["points".into(), "slug".into(), "gone".into()],
            ..Arrangement::default()
        };
        let projection = project(&table, &arrangement);
        // points, slug, then the ones not named in the order they were read (status is hidden).
        assert_eq!(projection.columns, vec![2, 0, 3, 4]);
        assert!(projection.shows_column(0) && !projection.shows_column(1));
        assert_eq!(projection.step_column(Some(0), 1), Some(3));
        assert_eq!(projection.step_column(Some(4), 1), Some(4));
        assert_eq!(projection.step_column(None, 1), Some(2));
        // A column the question returns later is shown, at the end.
        let wider = Table {
            columns: [table.columns.clone(), vec!["owner".into()]].concat(),
            rows: Vec::new(),
        };
        assert_eq!(project(&wider, &arrangement).columns, vec![2, 0, 3, 4, 5],);
    }

    #[test]
    fn the_order_a_view_keeps_lists_every_column() {
        let table = tasks();
        let arrangement = Arrangement {
            order: vec!["points".into()],
            hidden: vec!["tags".into()],
            ..Arrangement::default()
        };
        assert_eq!(
            column_order(&table.columns, &arrangement),
            ["points", "slug", "status", "done", "tags"]
        );
    }

    #[test]
    fn stepping_rows_stays_among_the_rows_shown() {
        let table = tasks();
        let projection = project(&table, &with(vec![filter("status", Op::Eq, json!("open"))]));
        assert_eq!(projection.step_row(Some(0), 1), Some(3));
        assert_eq!(projection.step_row(Some(3), 1), Some(3));
        assert_eq!(projection.step_row(Some(3), -5), Some(0));
        // A row filtered out has no place: the step starts from the edge.
        assert_eq!(projection.step_row(Some(2), 1), Some(0));
        assert_eq!(projection.step_row(None, -1), Some(3));
        assert!(!projection.shows_row(2));
        let none = project(&table, &with(vec![filter("status", Op::Eq, json!("zzz"))]));
        assert_eq!(none.step_row(None, 1), None);
        assert!(none.rows.is_empty() && none.narrowed());
    }

    #[test]
    fn objects_read_a_missing_key_as_null() {
        let rows = vec![json!({"a": 1, "b": "x"}), json!({"a": 2})];
        let columns = vec!["a".to_owned(), "b".to_owned()];
        let objects = Objects {
            columns: &columns,
            rows: &rows,
        };
        let projection = Projection::of(
            &objects,
            &with(vec![filter("b", Op::IsEmpty, Value::Null)]),
            Whole::Yes,
        );
        assert_eq!(projection.rows, vec![1]);
    }

    fn one_column(values: Vec<Value>) -> Table {
        Table {
            columns: vec!["v".to_owned()],
            rows: values.into_iter().map(|value| vec![value]).collect(),
        }
    }

    /// An operator that cannot test a column is said, never a silent zero: "contains" and
    /// "starts with" on numbers used to read a number and match nothing.
    #[test]
    fn an_operator_a_column_cannot_be_tested_with_is_said_not_zero() {
        let table = tasks();
        for (column, op, value) in [
            ("points", Op::Contains, json!("1")),
            ("points", Op::StartsWith, json!("1")),
            ("done", Op::Contains, json!("t")),
            ("done", Op::In, json!("true")),
            ("done", Op::Lt, json!("true")),
            ("tags", Op::StartsWith, json!("a")),
            ("tags", Op::Lt, json!("a")),
            ("tags", Op::In, json!("a")),
        ] {
            let projection = project(&table, &with(vec![filter(column, op, value)]));
            assert_eq!(
                projection.rows.len(),
                5,
                "{column} {op:?}: every row, none dropped"
            );
            assert!(!projection.filtered);
            assert!(
                matches!(projection.issues.as_slice(), [Issue::FilterKind { .. }]),
                "{column} {op:?}: {:?}",
                projection.issues
            );
            let words = projection.issues[0].words();
            assert!(
                words.contains(column) && words.contains("cannot test"),
                "{words}"
            );
        }
    }

    /// The one rule: every operator a kind is offered prepares a filter (given a value that
    /// fits), and every one it is not offered is refused as a kind, for every kind.
    #[test]
    fn the_operators_offered_are_exactly_the_ones_that_can_test() {
        let samples = [
            (Kind::Number, vec![json!(1), json!(2.5)]),
            (Kind::Text, vec![json!("a"), json!("b")]),
            (Kind::Bool, vec![json!(true), json!(false)]),
            (Kind::Structured, vec![json!(["a"]), json!({"@id": "x"})]),
            (Kind::Unknown, vec![Value::Null, json!("")]),
            (Kind::Mixed, vec![json!(1), json!("a")]),
        ];
        for (kind, values) in samples {
            let table = one_column(values);
            assert_eq!(Cells::kind(&table, 0), kind, "{kind:?}");
            for op in Op::ALL {
                let value = match kind {
                    Kind::Number => json!("1"),
                    Kind::Bool => json!("true"),
                    _ => json!("a"),
                };
                let projection = project(&table, &with(vec![filter("v", op, value)]));
                let refused = projection
                    .issues
                    .iter()
                    .any(|issue| matches!(issue, Issue::FilterKind { .. }));
                assert_eq!(
                    refused,
                    !op.allows(kind),
                    "{kind:?} {op:?}: offered {:?}",
                    Op::for_kind(kind)
                );
                assert_eq!(Op::for_kind(kind).contains(&op), op.allows(kind));
                if op.allows(kind) {
                    assert!(
                        projection.issues.is_empty(),
                        "{kind:?} {op:?}: {:?}",
                        projection.issues
                    );
                }
            }
        }
    }

    /// Which cell comes first never decides what a column is: a column of both numbers and text
    /// is mixed in either order, accepts only emptiness tests, and says so.
    #[test]
    fn a_mixed_column_is_refused_the_same_in_either_order() {
        for values in [
            vec![json!(5), json!("five"), Value::Null],
            vec![Value::Null, json!("five"), json!(5)],
        ] {
            let table = one_column(values);
            assert_eq!(Cells::kind(&table, 0), Kind::Mixed);
            for op in [Op::Eq, Op::Ne, Op::Contains, Op::Gt, Op::In] {
                let projection = project(&table, &with(vec![filter("v", op, json!("5"))]));
                assert_eq!(projection.rows.len(), 3);
                assert!(projection.issues[0].words().contains("more than one kind"));
            }
            // Emptiness is clear whatever the column holds: null cells, and only they, are empty.
            let empty = project(&table, &with(vec![filter("v", Op::IsEmpty, Value::Null)]));
            assert!(empty.issues.is_empty() && empty.rows.len() == 1);
            // A mixed column still sorts the same way every time: numbers, text, then empty.
            let sorted = project(
                &table,
                &Arrangement {
                    sort: Some(SavedSort {
                        property: "v".into(),
                        descending: false,
                    }),
                    ..Arrangement::default()
                },
            );
            let order: Vec<_> = sorted
                .rows
                .iter()
                .map(|row| table.rows[*row][0].clone())
                .collect();
            assert_eq!(order, vec![json!(5), json!("five"), Value::Null]);
        }
        // Empty cells belong to every kind: an empty string among numbers does not make a mix.
        assert_eq!(
            Cells::kind(&one_column(vec![json!(""), json!(3)]), 0),
            Kind::Number
        );
    }

    /// Integers of any width and floats compare by value, so the order is total and transitive
    /// (rounding one to the other's type made 2^53 + 1 equal to 2^53 and broke transitivity).
    #[test]
    fn numbers_of_every_width_are_one_exact_total_order() {
        let big = 9_007_199_254_740_993_i64; // 2^53 + 1, not a float
        let numbers: Vec<Number> = vec![
            json!(i64::MIN),
            json!(-1.5),
            json!(-0.0),
            json!(0),
            json!(0.5),
            json!(1),
            json!(9_007_199_254_740_992.0_f64),
            json!(big),
            json!(9_007_199_254_740_994.0_f64),
            json!(i64::MAX),
            json!(9.223_372_036_854_776e18_f64), // 2^63, above i64::MAX
            json!(u64::MAX),
            json!(1.8446744073709552e19_f64), // 2^64
            json!(1e300),
        ]
        .into_iter()
        .map(|value| match value {
            Value::Number(number) => number,
            _ => unreachable!(),
        })
        .collect();
        for (a, x) in numbers.iter().enumerate() {
            for (b, y) in numbers.iter().enumerate() {
                let order = compare_numbers(x, y);
                assert_eq!(order, compare_numbers(y, x).reverse(), "{x} vs {y}");
                // The list is in increasing order, except -0.0 and 0, which are equal.
                let expected = match (a, b) {
                    (2, 3) | (3, 2) => Ordering::Equal,
                    _ => a.cmp(&b),
                };
                assert_eq!(order, expected, "{x} vs {y}");
                for z in &numbers {
                    if order != Ordering::Greater && compare_numbers(y, z) != Ordering::Greater {
                        assert_ne!(compare_numbers(x, z), Ordering::Greater, "{x} ≤ {y} ≤ {z}");
                    }
                }
            }
        }
        // A filter and a sort read them alike: 2^53 + 1 is greater than the float 2^53.
        let table = one_column(
            [
                json!(9_007_199_254_740_992.0_f64),
                json!(big),
                json!(i64::MAX),
            ]
            .to_vec(),
        );
        let above = project(
            &table,
            &with(vec![filter("v", Op::Gt, json!("9007199254740992"))]),
        );
        assert_eq!(above.rows, vec![1, 2]);
        let equal = project(
            &table,
            &with(vec![filter("v", Op::Eq, json!("9007199254740992"))]),
        );
        assert_eq!(equal.rows, vec![0]);
    }

    /// Text "is" is exact (case matters); "contains" and "starts with" ignore case.
    #[test]
    fn text_is_is_case_sensitive_and_contains_ignores_case() {
        let table = one_column(vec![json!("Open"), json!("open"), json!("OPENED")]);
        let rows =
            |op, value: &str| project(&table, &with(vec![filter("v", op, json!(value))])).rows;
        assert_eq!(rows(Op::Eq, "open"), vec![1]);
        assert_eq!(rows(Op::Ne, "open"), vec![0, 2]);
        assert_eq!(rows(Op::Contains, "OPEN"), vec![0, 1, 2]);
        assert_eq!(rows(Op::StartsWith, "oPeN"), vec![0, 1, 2]);
    }
}
