use std::collections::HashSet;

use crate::algebra::patch::{Change, change_end};
use crate::utf8::{char_len, slice_from_char, slice_to_char};

/// A labelled block of whole rows. A read-only region's rows keep their text through every edit the user makes:
/// an edit may delete the rows around it, or add rows that an editable region next to them takes, but never change,
/// join, split or remove one of its rows, or put a row inside it. Rows outside every read-only region can be edited.
/// An editable region the user deletes every row of stays as an empty one, between the rows around it, and takes the
/// rows the user adds there again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineRegion {
    pub id: String,
    /// The first row, or the row an empty region sits above.
    pub start: usize,
    /// How many rows the region holds.
    pub len: usize,
    pub read_only: bool,
    /// Read-only text that an editable region's first row starts with, such as a field's label.
    pub label: Option<String>,
    /// Read-only text that each of an editable region's other rows starts with, and that rows the user adds get.
    pub prefix: Option<String>,
    /// The screen columns an editable region's rows wrap at, counting the label or prefix, when that is narrower than
    /// the window. A wrapped row's later screen lines start under the end of its label or prefix.
    pub width: Option<usize>,
}

impl LineRegion {
    /// A region holding rows `start` to `last`, both included.
    pub fn spanning(id: impl Into<String>, start: usize, last: usize, read_only: bool) -> Self {
        Self {
            id: id.into(),
            start,
            len: (last + 1).saturating_sub(start),
            read_only,
            label: None,
            prefix: None,
            width: None,
        }
    }

    /// An editable region with no rows, above row `start`.
    pub fn empty(id: impl Into<String>, start: usize) -> Self {
        Self {
            len: 0,
            ..Self::spanning(id, start, start, false)
        }
    }

    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    #[must_use]
    pub fn with_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = Some(prefix.into());
        self
    }

    #[must_use]
    pub fn with_width(mut self, width: usize) -> Self {
        self.width = Some(width);
        self
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The last row, one above `start` for an empty region, so -1 when that is the first row.
    pub fn end(&self) -> isize {
        self.start as isize + self.len as isize - 1
    }

    /// The same region holding rows `start` to `end`, which holds none when `end` is before `start`.
    #[must_use]
    fn between(&self, start: isize, end: isize) -> Self {
        let start = start.max(0);
        Self {
            start: start as usize,
            len: (end + 1 - start).max(0) as usize,
            ..self.clone()
        }
    }

    #[must_use]
    fn shifted(&self, delta: isize) -> Self {
        self.between(self.start as isize + delta, self.end() + delta)
    }

    fn guarded(&self) -> bool {
        !self.read_only && (nonempty(self.label.as_deref()) || nonempty(self.prefix.as_deref()))
    }
}

fn nonempty(text: Option<&str>) -> bool {
    text.is_some_and(|t| !t.is_empty())
}

/// A run of columns on a row of a read-only region, from `start` up to but not including `end`. The user can
/// edit an editable one's text, which grows and shrinks with what is typed into it, as a field on a form does. A
/// read-only one marks text such as a button. Both move along their row as the editable ones before them change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnRegion {
    pub id: String,
    pub row: usize,
    pub start: usize,
    pub end: usize,
    pub read_only: bool,
}

/// The read-only text `row` of `region` starts with.
pub fn protected_start(region: &LineRegion, row: usize) -> &str {
    if region.read_only {
        return "";
    }
    let text = if row == region.start {
        &region.label
    } else {
        &region.prefix
    };
    text.as_deref().unwrap_or("")
}

fn index_of_run(within: &[String], rows: &[String], from: usize) -> Option<usize> {
    if rows.len() > within.len() {
        return None;
    }
    (from..=within.len() - rows.len()).find(|&at| within[at..at + rows.len()] == *rows)
}

fn to_row(row: isize) -> usize {
    row.max(0) as usize
}

/// The regions after `change` is applied to `lines`, or `None` when the change would alter a read-only region.
/// Regions are sorted and disjoint. Regions above the change stay, regions below it shift by the rows it adds or
/// removes, and a region it reaches into follows its rows. An editable region grows with the rows typed into it or
/// next to it, and one whose rows are all deleted is left empty where they were.
pub fn regions_after(
    regions: &[LineRegion],
    lines: &[String],
    change: &Change,
) -> Option<Vec<LineRegion>> {
    let start = change.start;
    let end = change_end(change);
    let old_rows = &lines[start.row.min(lines.len())..(end.row + 1).min(lines.len())];
    let start_line = lines.get(start.row).map_or("", String::as_str);
    let prefix = slice_to_char(start_line, start.col);
    let suffix = lines
        .get(end.row)
        .map_or("", |l| slice_from_char(l, end.col));
    let mut joined = String::with_capacity(prefix.len() + change.new_text.len() + suffix.len());
    joined.push_str(prefix);
    joined.push_str(&change.new_text);
    joined.push_str(suffix);
    let new_rows: Vec<String> = joined.split('\n').map(str::to_owned).collect();
    let first = start.row as isize;
    let old_last = end.row as isize;
    let delta = new_rows.len() as isize - old_rows.len() as isize;
    let keeps_start_row = start.col == char_len(start_line) && change.old_text.starts_with('\n');
    let keeps_end_row = end.row > start.row
        && end.col == 0
        && new_rows.last().is_some_and(|row| row == suffix)
        && !keeps_start_row;

    let mut placed: Vec<Option<LineRegion>> = Vec::with_capacity(regions.len());
    // For each region, the first new row not taken by a read-only region before it.
    let mut first_free: Vec<usize> = Vec::with_capacity(regions.len());
    // For each region, the new row where a read-only region's rows start, when one reaches into the change.
    let mut run_start: Vec<Option<usize>> = Vec::with_capacity(regions.len());
    let mut cursor = 0usize;

    for region in regions {
        first_free.push(cursor);
        run_start.push(None);
        let (r_start, r_end) = (region.start as isize, region.end());
        if r_end < first {
            placed.push(Some(region.clone()));
            continue;
        }
        if r_start > old_last {
            placed.push(Some(region.shifted(delta)));
            continue;
        }
        if keeps_end_row && r_start == old_last && !region.read_only {
            placed.push(Some(region.between(
                (r_start + delta).max(first + cursor as isize),
                r_end + delta,
            )));
            continue;
        }
        if !region.read_only {
            placed.push(None);
            continue;
        }
        let above = r_start < first;
        let below = r_end > old_last;
        let block =
            &old_rows[to_row(r_start.max(first) - first)..to_row(r_end.min(old_last) - first + 1)];
        let at = if above && below {
            (new_rows.len() == old_rows.len()).then_some(0)
        } else if above {
            Some(0)
        } else if below {
            new_rows.len().checked_sub(block.len())
        } else {
            index_of_run(&new_rows, block, cursor)
        }?;
        if at < cursor
            || at + block.len() > new_rows.len()
            || new_rows[at..at + block.len()] != *block
        {
            return None;
        }
        if let Some(slot) = run_start.last_mut() {
            *slot = Some(at);
        }
        cursor = at + block.len();
        placed.push(Some(region.between(
            if above { r_start } else { first + at as isize },
            if below {
                r_end + delta
            } else {
                first + cursor as isize - 1
            },
        )));
    }

    let mut result: Vec<LineRegion> = Vec::with_capacity(regions.len());
    for (i, region) in regions.iter().enumerate() {
        if let Some(fixed) = &placed[i] {
            result.push(fixed.clone());
            continue;
        }
        let previous_end = result.last().map_or(-1, LineRegion::end);
        let next = run_start[i + 1..].iter().flatten().next().copied();
        let from = (previous_end + 1).max(if region.start as isize <= first {
            region.start as isize
        } else {
            first + first_free[i] as isize
        });
        let below = placed[i + 1..]
            .iter()
            .flatten()
            .next()
            .map_or(isize::MAX, |later| later.start as isize);
        let to = (below - 1).min(if region.end() > old_last {
            region.end() + delta
        } else {
            first + next.unwrap_or(new_rows.len()) as isize - 1
        });
        result.push(region.between(from, to.max(from - 1)));
    }

    let covered: isize = regions
        .iter()
        .filter(|r| r.end() >= first && r.start as isize <= old_last)
        .map(|r| r.end().min(old_last) - (r.start as isize).max(first) + 1)
        .sum();
    let last = first + new_rows.len() as isize - 1;
    let rows_after = RowsAfter {
        lines,
        new_rows: &new_rows,
        first,
        last,
        delta,
    };
    let claimed = if covered == old_rows.len() as isize {
        claim_new_rows(
            result,
            first,
            last,
            lines.len() as isize + delta,
            &rows_after,
        )?
    } else {
        result
    };
    keeps_protected_starts(regions, &claimed, first, old_last, delta, &rows_after)
        .then_some(claimed)
}

/// The rows of the text after a change that replaced rows from `first` with `new_rows`, which end at `last`, and moved
/// the rows below by `delta`.
struct RowsAfter<'a> {
    lines: &'a [String],
    new_rows: &'a [String],
    first: isize,
    last: isize,
    delta: isize,
}

impl<'a> RowsAfter<'a> {
    fn get(&self, row: isize) -> &'a str {
        let found = if row < self.first {
            usize::try_from(row).ok().and_then(|i| self.lines.get(i))
        } else if row <= self.last {
            self.new_rows.get(to_row(row - self.first))
        } else {
            usize::try_from(row - self.delta)
                .ok()
                .and_then(|i| self.lines.get(i))
        };
        found.map_or("", String::as_str)
    }
}

/// Whether the regions a change reaches keep their read-only starts: the first row of each editable one still starts
/// with its label, the second, each changed row and the row that was first still start with its prefix, and none with
/// a label lost all its rows. The change replaced rows `first` to `old_last` and moved the rows below by `delta`;
/// `row_after` gives each row's text after it. Regions the change does not reach are left to the host, whose edits do
/// not check them.
fn keeps_protected_starts(
    before: &[LineRegion],
    after: &[LineRegion],
    first: isize,
    old_last: isize,
    delta: isize,
    rows_after: &RowsAfter,
) -> bool {
    if !before.iter().any(LineRegion::guarded) {
        return true;
    }
    let kept: HashSet<&str> = after
        .iter()
        .filter(|region| !region.is_empty())
        .map(|region| region.id.as_str())
        .collect();
    if before
        .iter()
        .any(|region| nonempty(region.label.as_deref()) && !kept.contains(region.id.as_str()))
    {
        return false;
    }
    let last = old_last + delta;
    after.iter().all(|region| {
        if !region.guarded()
            || region.is_empty()
            || region.start as isize > last + 1
            || region.end() < first
        {
            return true;
        }
        let (r_start, r_end) = (region.start as isize, region.end());
        let second = (r_end > r_start).then_some(r_start + 1);
        let changed = r_start.max(first)..=last.min(r_end);
        let former_first = before
            .iter()
            .find(|other| other.id == region.id)
            .filter(|old| !old.is_empty())
            .map(|old| old.start as isize)
            .and_then(|old_start| {
                if old_start < first {
                    Some(old_start)
                } else if old_start > old_last {
                    Some(old_start + delta)
                } else {
                    None
                }
            })
            .filter(|&moved| moved > r_start && moved <= r_end);
        std::iter::once(r_start)
            .chain(second)
            .chain(changed)
            .chain(former_first)
            .all(|row| {
                rows_after
                    .get(row)
                    .starts_with(protected_start(region, to_row(row)))
            })
    })
}

/// Gives the rows from `first` to `last` that no region holds to the editable region just below them, when its rows
/// still start with its label and prefix with them on top, or else to the editable region just above them. `None` when
/// neither takes such rows and they sit between regions or the edges of the text, where the user may not add rows.
fn claim_new_rows(
    mut result: Vec<LineRegion>,
    first: isize,
    last: isize,
    line_count: isize,
    rows_after: &RowsAfter,
) -> Option<Vec<LineRegion>> {
    for i in 0..=result.len() {
        let previous = i.checked_sub(1).map(|j| result[j].clone());
        let next = result.get(i).cloned();
        let gap_start = first.max(previous.as_ref().map_or(-1, LineRegion::end) + 1);
        let gap_end = last.min(next.as_ref().map_or(isize::MAX, |n| n.start as isize) - 1);
        if gap_start > gap_end {
            continue;
        }
        let touches_below = next
            .as_ref()
            .is_some_and(|n| n.start as isize == gap_end + 1);
        let touches_above = previous.as_ref().is_some_and(|p| p.end() == gap_start - 1);
        let below_takes = next.as_ref().filter(|_| touches_below).is_some_and(|n| {
            !n.read_only
                && rows_after
                    .get(gap_start)
                    .starts_with(n.label.as_deref().unwrap_or(""))
                && (n.is_empty()
                    || rows_after
                        .get(n.start as isize)
                        .starts_with(n.prefix.as_deref().unwrap_or("")))
        });
        if let (true, Some(n)) = (below_takes, &next) {
            result[i] = n.between(gap_start, n.end());
        } else if let (true, Some(p)) = (touches_above, previous.as_ref().filter(|p| !p.read_only))
        {
            result[i - 1] = p.between(p.start as isize, gap_end);
        } else if (touches_above || gap_start == 0) && (touches_below || gap_end == line_count - 1)
        {
            return None;
        }
    }
    Some(result)
}

/// The regions after whole rows `from` to `to - 1` are replaced by `count` rows that no region claims. An empty region
/// where the rows are inserted stays below them, as one starting there would.
pub fn regions_after_rows(
    regions: &[LineRegion],
    from: usize,
    to: usize,
    count: usize,
) -> Vec<LineRegion> {
    let delta = count as isize - (to as isize - from as isize);
    let (from_row, to_row) = (from as isize, to as isize);
    regions
        .iter()
        .filter_map(|region| {
            let (start, end) = (region.start as isize, region.end());
            if region.is_empty() && start == to_row {
                Some(region.shifted(delta))
            } else if end < from_row {
                Some(region.clone())
            } else if start >= to_row {
                Some(region.shifted(delta))
            } else if start < from_row && end >= to_row {
                Some(region.between(start, end + delta))
            } else if start < from_row {
                Some(region.between(start, from_row - 1))
            } else if end >= to_row {
                Some(region.between(from_row + count as isize, end + delta))
            } else {
                None
            }
        })
        .collect()
}

/// The region holding `row`, if any.
pub fn region_at(regions: &[LineRegion], row: usize) -> Option<&LineRegion> {
    let idx = regions.partition_point(|r| r.end() < row as isize);
    regions.get(idx).filter(|r| r.start <= row)
}

/// Fails with a message unless `regions` are sorted, disjoint and inside `lines`, only editable ones without a label
/// are empty, and each row of an editable one starts with the text it protects.
pub fn check_regions(regions: &[LineRegion], lines: &[String]) -> Result<(), String> {
    let mut previous = -1isize;
    for region in regions {
        if region.is_empty() && (region.read_only || nonempty(region.label.as_deref())) {
            return Err(format!(
                "region {} has no rows, which only an editable region without a label may have",
                region.id
            ));
        }
        if (region.start as isize) <= previous {
            return Err(format!("region {} overlaps the one before it", region.id));
        }
        if region.end() >= lines.len() as isize {
            return Err(format!("region {} runs past the last row", region.id));
        }
        if region.read_only
            && (nonempty(region.label.as_deref()) || nonempty(region.prefix.as_deref()))
        {
            return Err(format!(
                "read-only region {} has a label or prefix",
                region.id
            ));
        }
        for (row, line) in lines.iter().enumerate().skip(region.start).take(region.len) {
            if !line.starts_with(protected_start(region, row)) {
                return Err(format!(
                    "row {row} does not start with the label or prefix of region {}",
                    region.id
                ));
            }
        }
        previous = region.end();
    }
    Ok(())
}

/// Fails with a message unless `columns` are sorted, disjoint, inside their rows and on rows of read-only regions in
/// `regions`.
pub fn check_column_regions(
    columns: &[ColumnRegion],
    regions: &[LineRegion],
    lines: &[String],
) -> Result<(), String> {
    let mut previous: Option<&ColumnRegion> = None;
    for column in columns {
        if column.start > column.end {
            return Err(format!("column region {} ends before it starts", column.id));
        }
        if lines
            .get(column.row)
            .is_none_or(|line| column.end > char_len(line))
        {
            return Err(format!("column region {} runs past its row", column.id));
        }
        if !region_at(regions, column.row).is_some_and(|region| region.read_only) {
            return Err(format!(
                "column region {} is not on a row of a read-only region",
                column.id
            ));
        }
        if previous
            .is_some_and(|p| column.row < p.row || (column.row == p.row && column.start < p.end))
        {
            return Err(format!(
                "column region {} overlaps or comes before the one before it",
                column.id
            ));
        }
        previous = Some(column);
    }
    Ok(())
}

/// The index of the editable column region that holds every column `change` touches, when the change stays on one
/// row.
pub fn field_of(columns: &[ColumnRegion], change: &Change) -> Option<usize> {
    if change.old_text.contains('\n') || change.new_text.contains('\n') {
        return None;
    }
    let Change {
        start, old_text, ..
    } = change;
    let end = start.col + char_len(old_text);
    columns
        .iter()
        .position(|c| !c.read_only && c.row == start.row && c.start <= start.col && end <= c.end)
}

/// The column regions after `change`, which lies inside the field at index `field`: the field takes the change,
/// and those after it move.
pub fn columns_after_field_edit(
    columns: &[ColumnRegion],
    field: usize,
    change: &Change,
) -> Vec<ColumnRegion> {
    let delta = char_len(&change.new_text) as isize - char_len(&change.old_text) as isize;
    let moved = |col: usize| col.saturating_add_signed(delta);
    let Some(target) = columns.get(field) else {
        return columns.to_vec();
    };
    columns
        .iter()
        .enumerate()
        .map(|(i, c)| {
            if i == field {
                ColumnRegion {
                    end: moved(c.end),
                    ..c.clone()
                }
            } else if c.row == target.row && c.start >= target.end {
                ColumnRegion {
                    start: moved(c.start),
                    end: moved(c.end),
                    ..c.clone()
                }
            } else {
                c.clone()
            }
        })
        .collect()
}

/// The column regions after an edit took `before` to `after`. Each sits on a read-only region's row, which the edit
/// kept, so it moves with that region. Both lists hold the same read-only regions in the same order.
pub fn columns_after_rows(
    columns: &[ColumnRegion],
    before: &[LineRegion],
    after: &[LineRegion],
) -> Vec<ColumnRegion> {
    if columns.is_empty() {
        return Vec::new();
    }
    let kept: Vec<&LineRegion> = after.iter().filter(|r| r.read_only).collect();
    let shifts: Vec<(&LineRegion, isize)> = before
        .iter()
        .filter(|r| r.read_only)
        .enumerate()
        .map(|(i, region)| {
            let shift = kept
                .get(i)
                .map_or(0, |k| k.start as isize - region.start as isize);
            (region, shift)
        })
        .collect();
    columns
        .iter()
        .map(|column| {
            let shift = shifts
                .iter()
                .find(|(region, _)| {
                    region.start <= column.row && column.row as isize <= region.end()
                })
                .map_or(0, |&(_, shift)| shift);
            ColumnRegion {
                row: column.row.saturating_add_signed(shift),
                ..column.clone()
            }
        })
        .collect()
}

/// The column regions after whole rows `from` to `to - 1` are replaced by `count` rows: those on them are dropped.
pub fn columns_after_row_edit(
    columns: &[ColumnRegion],
    from: usize,
    to: usize,
    count: usize,
) -> Vec<ColumnRegion> {
    let delta = count as isize - (to as isize - from as isize);
    columns
        .iter()
        .filter_map(|column| {
            if column.row < from {
                Some(column.clone())
            } else if column.row >= to {
                Some(ColumnRegion {
                    row: column.row.saturating_add_signed(delta),
                    ..column.clone()
                })
            } else {
                None
            }
        })
        .collect()
}

/// The column region holding column `col` of `row`, if any. An empty one holds its own column.
pub fn column_region_at(columns: &[ColumnRegion], row: usize, col: usize) -> Option<&ColumnRegion> {
    columns.iter().find(|c| {
        c.row == row && c.start <= col && (col < c.end || (c.start == c.end && col == c.start))
    })
}
