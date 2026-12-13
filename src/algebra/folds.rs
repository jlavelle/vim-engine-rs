use std::sync::Arc;

use crate::algebra::gap_buffer::GapBuffer;
use crate::algebra::patch::{Edit, transport_row};

/// A fold's rows, counted from the top of the buffer, and its state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub closed: bool,
    /// Vim's `FD_LEVEL`: the fold, and every fold inside it, is closed from the depth down that 'foldlevel' names.
    pub level: bool,
    /// A one-line fold whose line takes more than 'foldminlines' screen lines, so it can close, as Vim's `fd_small`.
    pub tall: bool,
}

/// A fold and the folds inside it, with rows counted from the top of the buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fold {
    pub start: usize,
    pub end: usize,
    pub closed: bool,
    pub level: bool,
    pub tall: bool,
    pub children: Vec<Fold>,
}

impl Fold {
    pub fn span(&self) -> Span {
        Span {
            start: self.start,
            end: self.end,
            closed: self.closed,
            level: self.level,
            tall: self.tall,
        }
    }
}

/// Whether a closed fold shows as one line, which Vim's `checkSmall()` refuses for a fold of 'foldminlines' lines or fewer.
#[inline]
pub fn hides(span: &Span) -> bool {
    span.end > span.start || span.tall
}

/// A fold as a forest stores it, with its rows counted from where its forest's rows count from.
#[derive(Debug, Clone)]
struct FoldNode {
    start: isize,
    end: isize,
    closed: bool,
    level: bool,
    tall: bool,
    /// Rows counted from this fold's first row.
    children: Forest,
}

impl FoldNode {
    fn hides(&self) -> bool {
        self.end > self.start || self.tall
    }

    fn flag(&self) -> Flag {
        flag_of(self.closed, self.level)
    }
}

/// Folds form a forest of row ranges: siblings are sorted and disjoint, and every child lies inside its parent.
/// Operations are pure and keep that invariant. The depth of a fold is the number of folds around it.
///
/// A fold counts its rows from the first row of the fold around it, and the folds of one level from index `split` on
/// are moved by `after` while the ones before it are moved by `before`. Moving every fold below an edit then changes
/// one number on each level the edit reaches, instead of copying the folds it moves.
#[derive(Debug, Clone)]
pub struct Forest {
    nodes: Arc<[FoldNode]>,
    split: usize,
    before: isize,
    after: isize,
}

impl Default for Forest {
    fn default() -> Self {
        Self::empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowRange {
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RangeSpec {
    pub start: usize,
    pub end: usize,
    pub closed: bool,
}

/// Larger than any row, standing for the end of the buffer.
const UNBOUNDED: isize = isize::MAX / 4;

fn row_of(row: usize) -> isize {
    row as isize
}

fn to_row(row: isize) -> usize {
    row.max(0) as usize
}

impl Forest {
    pub fn empty() -> Self {
        Self::from_nodes(Vec::new())
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Whether the two forests are the same value, which is cheap to tell and never wrongly true.
    pub fn same_as(&self, other: &Self) -> bool {
        (self.nodes.is_empty() && other.nodes.is_empty())
            || (Arc::ptr_eq(&self.nodes, &other.nodes)
                && self.split == other.split
                && self.before == other.before
                && self.after == other.after)
    }

    fn from_nodes(nodes: Vec<FoldNode>) -> Self {
        Self {
            nodes: Arc::from(nodes),
            split: 0,
            before: 0,
            after: 0,
        }
    }

    fn with_nodes(&self, nodes: Vec<FoldNode>) -> Self {
        Self {
            nodes: Arc::from(nodes),
            ..self.clone()
        }
    }

    fn len(&self) -> usize {
        self.nodes.len()
    }

    fn offset_of(&self, i: usize) -> isize {
        if i < self.split {
            self.before
        } else {
            self.after
        }
    }

    fn start_at(&self, i: usize, origin: isize) -> isize {
        origin + self.offset_of(i) + self.nodes[i].start
    }

    fn end_at(&self, i: usize, origin: isize) -> isize {
        origin + self.offset_of(i) + self.nodes[i].end
    }

    /// The fold at index `i` of a forest whose rows count from `origin`, with its rows counted from the top.
    fn node_at(&self, i: usize, origin: isize) -> FoldNode {
        moved(&self.nodes[i], origin + self.offset_of(i))
    }

    /// The forest with every fold `by` rows further down.
    fn rebased(&self, by: isize) -> Self {
        if by == 0 || self.is_empty() {
            return self.clone();
        }
        Self {
            before: self.before + by,
            after: self.after + by,
            ..self.clone()
        }
    }

    /// The same forest with the folds before index `k` moved by `before` and the rest by `after`.
    fn split_at(&self, k: usize) -> Self {
        if k == self.split {
            return self.clone();
        }
        if self.before == self.after {
            return Self {
                split: k,
                ..self.clone()
            };
        }
        let mut next = self.nodes.to_vec();
        let by = if k < self.split {
            self.before - self.after
        } else {
            self.after - self.before
        };
        let moving = k.min(self.split)..k.max(self.split);
        for (slot, node) in next[moving.clone()].iter_mut().zip(&self.nodes[moving]) {
            *slot = moved(node, by);
        }
        Self {
            nodes: Arc::from(next),
            split: k,
            ..self.clone()
        }
    }

    /// Replaces the folds at indexes `i` to `j - 1` with `items`, whose rows count from the top.
    fn splice(&self, i: usize, j: usize, items: &[FoldNode], origin: isize) -> Self {
        let g = self.split_at(j);
        let by = -(origin + g.before);
        let count = items.len();
        let mut nodes = Vec::with_capacity(i + count + g.len() - j);
        nodes.extend_from_slice(&g.nodes[..i]);
        nodes.extend(items.iter().map(|node| moved(node, by)));
        nodes.extend_from_slice(&g.nodes[j..]);
        Self {
            nodes: Arc::from(nodes),
            split: i + count,
            ..g
        }
    }

    /// Moves the folds from index `k` on by `by` rows.
    fn shifted_from(&self, k: usize, by: isize) -> Self {
        if by == 0 || k >= self.len() {
            return self.clone();
        }
        let g = self.split_at(k);
        Self {
            after: g.after + by,
            ..g
        }
    }

    /// The forest with the fold at index `i` replaced by `node`, which keeps that fold's rows.
    fn replaced(&self, i: usize, node: FoldNode) -> Self {
        let mut nodes = self.nodes.to_vec();
        nodes[i] = node;
        self.with_nodes(nodes)
    }

    /// The index of the last fold starting at or before `row`, or -1, found by bisection.
    fn last_starting_by(&self, origin: isize, row: isize) -> isize {
        let before = row - origin - self.before;
        let after = row - origin - self.after;
        let (mut low, mut high) = (-1isize, self.len() as isize - 1);
        while low < high {
            let mid = (low + high + 1) >> 1;
            let target = if (mid as usize) < self.split {
                before
            } else {
                after
            };
            if self.nodes[mid as usize].start <= target {
                low = mid;
            } else {
                high = mid - 1;
            }
        }
        low
    }

    /// The index of the first fold that ends at or after `row`, found by bisection.
    fn first_ending_at_or_after(&self, origin: isize, row: isize) -> usize {
        let before = row - origin - self.before;
        let after = row - origin - self.after;
        let (mut low, mut high) = (0usize, self.len());
        while low < high {
            let mid = usize::midpoint(low, high);
            let target = if mid < self.split { before } else { after };
            if self.nodes[mid].end < target {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        low
    }

    /// The index of the sibling containing `row`.
    fn sibling_at(&self, origin: isize, row: isize) -> Option<usize> {
        let i = usize::try_from(self.last_starting_by(origin, row)).ok()?;
        (self.end_at(i, origin) >= row).then_some(i)
    }

    /// The folds at indexes `from` to `to - 1`, with their rows counted from where the forest's rows count from.
    fn between(&self, from: usize, to: usize) -> Self {
        Self::from_nodes(
            (from..to)
                .map(|i| moved(&self.nodes[i], self.offset_of(i)))
                .collect(),
        )
    }

    /// The forest of `nodes`, whose rows count from the top, with its rows counted from `origin`.
    fn at_origin(nodes: Vec<FoldNode>, origin: isize) -> Self {
        Self::from_nodes(if origin == 0 {
            nodes
        } else {
            nodes.iter().map(|node| moved(node, -origin)).collect()
        })
    }

    fn map_nodes(&self, mut f: impl FnMut(&FoldNode) -> FoldNode) -> Self {
        self.with_nodes(self.nodes.iter().map(&mut f).collect())
    }
}

/// A fold `by` rows further down, with the folds inside it.
fn moved(node: &FoldNode, by: isize) -> FoldNode {
    if by == 0 {
        node.clone()
    } else {
        FoldNode {
            start: node.start + by,
            end: node.end + by,
            ..node.clone()
        }
    }
}

/// The fold given new rows, leaving the folds inside it where they were.
fn resized(node: &FoldNode, start: isize, end: isize) -> FoldNode {
    FoldNode {
        start,
        end,
        children: node.children.rebased(node.start - start),
        ..node.clone()
    }
}

pub fn empty_forest() -> Forest {
    Forest::empty()
}

pub fn is_empty(forest: &Forest) -> bool {
    forest.is_empty()
}

/// The folds of a forest with their rows counted from the top of the buffer.
pub fn to_folds(forest: &Forest) -> Vec<Fold> {
    folds_from(forest, 0)
}

fn folds_from(forest: &Forest, origin: isize) -> Vec<Fold> {
    (0..forest.len())
        .map(|i| fold_of(forest, i, origin))
        .collect()
}

fn fold_of(forest: &Forest, i: usize, origin: isize) -> Fold {
    let node = &forest.nodes[i];
    let start = forest.start_at(i, origin);
    Fold {
        start: to_row(start),
        end: to_row(forest.end_at(i, origin)),
        closed: node.closed,
        level: node.level,
        tall: node.tall,
        children: folds_from(&node.children, start),
    }
}

/// The forest of folds whose rows count from the top of the buffer.
pub fn from_folds(folds: &[Fold]) -> Forest {
    encode(folds, 0)
}

fn encode(folds: &[Fold], origin: usize) -> Forest {
    Forest::from_nodes(
        folds
            .iter()
            .map(|fold| FoldNode {
                start: row_of(fold.start) - row_of(origin),
                end: row_of(fold.end) - row_of(origin),
                closed: fold.closed,
                level: fold.level,
                tall: fold.tall,
                children: encode(&fold.children, fold.start),
            })
            .collect(),
    )
}

pub fn create(forest: &Forest, start: usize, end: usize, closed: bool) -> Forest {
    create_with_range(forest, 0, row_of(start), row_of(end), closed).0
}

fn create_with_range(
    forest: &Forest,
    origin: isize,
    start: isize,
    end: isize,
    closed: bool,
) -> (Forest, (isize, isize)) {
    if let Some(inside) = forest.sibling_at(origin, start)
        && end <= forest.end_at(inside, origin)
    {
        let node = &forest.nodes[inside];
        let (children, range) = create_with_range(
            &node.children,
            forest.start_at(inside, origin),
            start,
            end,
            closed,
        );
        let next = FoldNode {
            children,
            ..node.clone()
        };
        return (forest.replaced(inside, next), range);
    }
    let lo = forest.first_ending_at_or_after(origin, start);
    let hi = (forest.last_starting_by(origin, end) + 1).max(lo as isize) as usize;
    let from = if lo < hi {
        start.min(forest.start_at(lo, origin))
    } else {
        start
    };
    let to = if lo < hi {
        end.max(forest.end_at(hi - 1, origin))
    } else {
        end
    };
    let adopted: Vec<FoldNode> = (lo..hi).map(|i| forest.node_at(i, origin)).collect();
    let fresh = FoldNode {
        start: from,
        end: to,
        closed,
        level: false,
        tall: false,
        children: Forest::at_origin(adopted, from),
    };
    (forest.splice(lo, hi, &[fresh], origin), (from, to))
}

struct Pending {
    range: RangeSpec,
    children: Vec<usize>,
}

fn pending_fold(arena: &[Pending], index: usize) -> Fold {
    let pending = &arena[index];
    Fold {
        start: pending.range.start,
        end: pending.range.end,
        closed: pending.range.closed,
        level: false,
        tall: false,
        children: pending
            .children
            .iter()
            .map(|&child| pending_fold(arena, child))
            .collect(),
    }
}

/// The forest `create` builds from `ranges` taken widest first from the top. Ranges that nest, as a host's folds
/// usually do, are placed in one pass.
pub fn from_ranges(ranges: &[RangeSpec]) -> Forest {
    let mut sorted: Vec<RangeSpec> = ranges.to_vec();
    sorted.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| b.end.cmp(&a.end)));
    let mut arena: Vec<Pending> = Vec::with_capacity(sorted.len());
    let mut roots: Vec<usize> = Vec::new();
    let mut around: Vec<usize> = Vec::new();
    for range in &sorted {
        while around
            .last()
            .is_some_and(|&top| arena[top].range.end < range.start)
        {
            around.pop();
        }
        let parent = around.last().copied();
        if range.end < range.start || parent.is_some_and(|p| range.end > arena[p].range.end) {
            return sorted.iter().fold(empty_forest(), |forest, r| {
                create(&forest, r.start, r.end, r.closed)
            });
        }
        let index = arena.len();
        arena.push(Pending {
            range: *range,
            children: Vec::new(),
        });
        match parent {
            Some(p) => arena[p].children.push(index),
            None => roots.push(index),
        }
        around.push(index);
    }
    let folds: Vec<Fold> = roots
        .iter()
        .map(|&root| pending_fold(&arena, root))
        .collect();
    from_folds(&folds)
}

/// Recomputes `closed` for the folds that follow 'foldlevel' (those with `level` set and every fold inside them): a
/// fold at depth `depth` is closed when `depth >= foldlevel`.
pub fn settle(forest: &Forest, foldlevel: usize) -> Forest {
    settle_from(forest, foldlevel, 0, false)
}

fn settle_from(forest: &Forest, foldlevel: usize, depth: usize, inherited: bool) -> Forest {
    let mut changed = false;
    let nodes: Vec<FoldNode> = forest
        .nodes
        .iter()
        .map(|node| {
            let use_level = inherited || node.level;
            let closed = if use_level {
                depth >= foldlevel
            } else {
                node.closed
            };
            let children = settle_from(&node.children, foldlevel, depth + 1, use_level);
            if closed == node.closed && children.same_as(&node.children) {
                return node.clone();
            }
            changed = true;
            FoldNode {
                closed,
                children,
                ..node.clone()
            }
        })
        .collect();
    if changed {
        forest.with_nodes(nodes)
    } else {
        forest.clone()
    }
}

/// Vim's `newFoldLevel()` when folds were changed by hand: the outermost folds start following 'foldlevel' again.
pub fn follow_level(forest: &Forest) -> Forest {
    forest.map_nodes(|node| FoldNode {
        level: true,
        ..node.clone()
    })
}

/// The folds with each one following 'foldlevel'.
fn with_level(forest: &Forest) -> Forest {
    if forest.nodes.iter().all(|node| node.level) {
        return forest.clone();
    }
    follow_level(forest)
}

/// Every fold open, with a state of its own.
fn open_all(forest: &Forest) -> Forest {
    forest.map_nodes(|node| FoldNode {
        closed: false,
        level: false,
        children: open_all(&node.children),
        ..node.clone()
    })
}

#[derive(Debug, Clone)]
pub struct ManualResult {
    pub forest: Forest,
    /// Some fold contained the row.
    pub found: bool,
    /// A fold was opened or closed.
    pub acted: bool,
}

struct ManualStep {
    row: isize,
    opening: bool,
    recurse: bool,
    foldlevel: usize,
    found: bool,
    acted: bool,
}

impl ManualStep {
    /// Visits the fold of `level` around the row. Gives the forest and whether the fold was left open.
    fn visit(
        &mut self,
        level: &Forest,
        origin: isize,
        depth: usize,
        initial_use_level: bool,
    ) -> (Forest, bool) {
        let Some(i) = level.sibling_at(origin, self.row) else {
            return (level.clone(), false);
        };
        self.found = true;
        let node = &level.nodes[i];
        let mut use_level = initial_use_level;
        let mut closed = node.closed;
        let mut flag = node.level;
        let mut children = node.children.clone();
        if use_level || node.level {
            use_level = true;
            closed = depth >= self.foldlevel;
            flag = false;
            children = with_level(&children);
        }
        let mut stops = false;
        if !self.opening && self.recurse {
            if !closed {
                self.acted = true;
                closed = true;
            }
        } else if closed {
            if self.opening {
                closed = false;
                self.acted = true;
                if self.recurse {
                    children = open_all(&children);
                }
            }
            stops = true;
        }
        if !stops {
            let (inner, inner_open) =
                self.visit(&children, level.start_at(i, origin), depth + 1, use_level);
            children = inner;
            if !(self.opening || inner_open) {
                closed = true;
                self.acted = true;
            }
        }
        let next = FoldNode {
            closed,
            level: flag,
            children,
            ..node.clone()
        };
        (level.replaced(i, next), !stops)
    }
}

/// Opens or closes the fold containing `row`, as Vim's `setManualFold()`: folds on the way that follow 'foldlevel'
/// turn into folds with their own state; opening opens the outermost closed one, closing closes the innermost open one,
/// and `recurse` opens everything inside the one it opens, or closes every fold around the row.
pub fn set_manual(
    forest: &Forest,
    row: usize,
    opening: bool,
    recurse: bool,
    foldlevel: usize,
) -> ManualResult {
    let mut step = ManualStep {
        row: row_of(row),
        opening,
        recurse,
        foldlevel,
        found: false,
        acted: false,
    };
    let (result, _) = step.visit(forest, 0, 0, false);
    ManualResult {
        forest: if step.found { result } else { forest.clone() },
        found: step.found,
        acted: step.acted,
    }
}

/// Creates a fold the way Vim's `foldCreate()` does. The flag is Vim's `w_fold_manual` afterwards, when it became set.
pub fn create_fold(forest: &Forest, start: usize, end: usize, foldlevel: usize) -> (Forest, bool) {
    let (start, end) = (row_of(start), row_of(end));
    let mut use_level = false;
    let mut closed = false;
    let mut level = 0usize;
    let mut gap = forest.clone();
    let mut origin = 0isize;
    while let Some(i) = gap.sibling_at(origin, start) {
        if gap.end_at(i, origin) < end {
            break;
        }
        let fold = &gap.nodes[i];
        if use_level || fold.level {
            use_level = true;
            if level >= foldlevel {
                closed = true;
            }
        } else if fold.closed {
            closed = true;
        }
        level += 1;
        origin = gap.start_at(i, origin);
        let children = fold.children.clone();
        gap = children;
    }
    let (created, range) = create_with_range(forest, 0, start, end, true);
    if !(use_level && !closed && level < foldlevel) {
        return (created, !use_level);
    }
    (visit_created(&created, 0, 0, start, range, foldlevel), true)
}

fn visit_created(
    siblings: &Forest,
    base: isize,
    depth: usize,
    start: isize,
    created: (isize, isize),
    foldlevel: usize,
) -> Forest {
    let Some(i) = siblings.sibling_at(base, start) else {
        return siblings.clone();
    };
    let node = &siblings.nodes[i];
    let from = siblings.start_at(i, base);
    let is_new = from == created.0 && siblings.end_at(i, base) == created.1;
    let children = with_level(&node.children);
    siblings.replaced(
        i,
        FoldNode {
            closed: is_new || depth >= foldlevel,
            level: false,
            children: if is_new {
                children
            } else {
                visit_created(&children, from, depth + 1, start, created, foldlevel)
            },
            ..node.clone()
        },
    )
}

/// The chain of folds containing `row`, outermost first.
pub fn folds_at(forest: &Forest, row: usize) -> Vec<Span> {
    let row = row_of(row);
    let mut chain = Vec::new();
    let mut level = forest.clone();
    let mut origin = 0isize;
    while let Some(i) = level.sibling_at(origin, row) {
        let node = &level.nodes[i];
        let by = origin + level.offset_of(i);
        chain.push(Span {
            start: to_row(node.start + by),
            end: to_row(node.end + by),
            closed: node.closed,
            level: node.level,
            tall: node.tall,
        });
        origin = node.start + by;
        let children = node.children.clone();
        level = children;
    }
    chain
}

/// The innermost fold containing `row`, with the folds inside it.
pub fn fold_at(forest: &Forest, row: usize) -> Option<Fold> {
    let row = row_of(row);
    let mut found: Option<(Forest, usize, isize)> = None;
    let mut level = forest.clone();
    let mut origin = 0isize;
    while let Some(i) = level.sibling_at(origin, row) {
        found = Some((level.clone(), i, origin));
        origin = level.start_at(i, origin);
        let children = level.nodes[i].children.clone();
        level = children;
    }
    found.map(|(level, i, origin)| fold_of(&level, i, origin))
}

pub fn level_at(forest: &Forest, row: usize) -> usize {
    folds_at(forest, row).len()
}

/// The outermost closed fold containing `row`: the lines shown as one fold line.
pub fn closed_at(forest: &Forest, row: usize) -> Option<RowRange> {
    let row = row_of(row);
    let mut level = forest.clone();
    let mut origin = 0isize;
    loop {
        let i = usize::try_from(level.last_starting_by(origin, row)).ok()?;
        let node = &level.nodes[i];
        let by = origin + level.offset_of(i);
        if node.end + by < row {
            return None;
        }
        if node.closed && node.hides() {
            return Some(RowRange {
                start: to_row(node.start + by),
                end: to_row(node.end + by),
            });
        }
        origin = node.start + by;
        let children = node.children.clone();
        level = children;
    }
}

/// Whether some fold is closed and hides lines.
pub fn any_hidden(forest: &Forest) -> bool {
    forest
        .nodes
        .iter()
        .any(|node| (node.closed && node.hides()) || any_hidden(&node.children))
}

fn map_chain(
    forest: &Forest,
    origin: isize,
    row: isize,
    depth: usize,
    update: &impl Fn(FoldNode, usize) -> FoldNode,
) -> Forest {
    let Some(i) = forest.sibling_at(origin, row) else {
        return forest.clone();
    };
    let node = &forest.nodes[i];
    let children = map_chain(
        &node.children,
        forest.start_at(i, origin),
        row,
        depth + 1,
        update,
    );
    let with_children = if children.same_as(&node.children) {
        node.clone()
    } else {
        FoldNode {
            children,
            ..node.clone()
        }
    };
    forest.replaced(i, update(with_children, depth))
}

fn map_all(forest: &Forest, depth: usize, update: &impl Fn(FoldNode, usize) -> FoldNode) -> Forest {
    forest.map_nodes(|node| {
        update(
            FoldNode {
                children: map_all(&node.children, depth + 1, update),
                ..node.clone()
            },
            depth,
        )
    })
}

fn set_all(forest: &Forest, closed: bool) -> Forest {
    map_all(forest, 0, &|node, _| FoldNode { closed, ..node })
}

/// `zo`: opens `count` levels of closed folds at `row`, starting from the outermost closed one.
pub fn open(forest: &Forest, row: usize, count: usize) -> Forest {
    let Some(first) = folds_at(forest, row).iter().position(|f| f.closed) else {
        return forest.clone();
    };
    map_chain(forest, 0, row_of(row), 0, &|node, depth| {
        if depth >= first && depth < first + count {
            FoldNode {
                closed: false,
                ..node
            }
        } else {
            node
        }
    })
}

/// `zO`: opens the outermost closed fold containing `row` and every fold inside it.
pub fn open_recursive(forest: &Forest, row: usize) -> Forest {
    let Some(first) = folds_at(forest, row).iter().position(|f| f.closed) else {
        return forest.clone();
    };
    map_chain(forest, 0, row_of(row), 0, &|node, depth| {
        if depth == first {
            FoldNode {
                closed: false,
                children: set_all(&node.children, false),
                ..node
            }
        } else {
            node
        }
    })
}

/// `zc`: closes the innermost open fold at `row`, or the one around the outermost closed fold when all are closed.
pub fn close(forest: &Forest, row: usize, count: usize) -> Forest {
    let chain = folds_at(forest, row);
    if chain.is_empty() {
        return forest.clone();
    }
    let visible = chain.iter().position(|f| f.closed).unwrap_or(chain.len());
    let innermost = visible.saturating_sub(1);
    map_chain(forest, 0, row_of(row), 0, &|node, depth| {
        if depth <= innermost && depth + count > innermost {
            FoldNode {
                closed: true,
                ..node
            }
        } else {
            node
        }
    })
}

/// `zC`: closes every fold containing `row`.
pub fn close_recursive(forest: &Forest, row: usize) -> Forest {
    map_chain(forest, 0, row_of(row), 0, &|node, _| FoldNode {
        closed: true,
        ..node
    })
}

/// `za`: opens a closed fold at `row`, or closes the fold it is in.
pub fn toggle(forest: &Forest, row: usize, count: usize, shown_closed: Option<bool>) -> Forest {
    let is_closed = shown_closed.unwrap_or_else(|| closed_at(forest, row).is_some());
    if is_closed {
        open(forest, row, count)
    } else {
        close(forest, row, count)
    }
}

/// `zA`: like `za`, recursively.
pub fn toggle_recursive(forest: &Forest, row: usize, shown_closed: Option<bool>) -> Forest {
    let is_closed = shown_closed.unwrap_or_else(|| closed_at(forest, row).is_some());
    if is_closed {
        open_recursive(forest, row)
    } else {
        close_recursive(forest, row)
    }
}

/// `zv`: opens just enough folds to show `row`.
pub fn reveal(forest: &Forest, row: usize) -> Forest {
    map_chain(forest, 0, row_of(row), 0, &|node, _| FoldNode {
        closed: false,
        ..node
    })
}

/// Closes the folds at depth `level` and deeper and opens the rest, as setting 'foldlevel' does.
pub fn apply_level(forest: &Forest, level: usize) -> Forest {
    map_all(forest, 0, &|node, depth| FoldNode {
        closed: depth >= level,
        ..node
    })
}

pub fn max_depth(forest: &Forest) -> usize {
    forest
        .nodes
        .iter()
        .map(|node| 1 + max_depth(&node.children))
        .max()
        .unwrap_or(0)
}

/// `zd`: deletes the fold at `row` (the closed one shown there, else the innermost), moving its children up.
pub fn remove(forest: &Forest, row: usize, recursive: bool) -> Forest {
    let chain = folds_at(forest, row);
    if chain.is_empty() {
        return forest.clone();
    }
    let depth = chain
        .iter()
        .position(|f| f.closed && hides(f))
        .unwrap_or(chain.len() - 1);
    remove_at(forest, 0, row_of(row), depth, recursive)
}

/// Deletes the fold `depth` folds deep around `row`, moving its children up unless `recursive`.
fn remove_at(forest: &Forest, origin: isize, row: isize, depth: usize, recursive: bool) -> Forest {
    let Some(i) = forest.sibling_at(origin, row) else {
        return forest.clone();
    };
    let fold = forest.node_at(i, origin);
    if depth > 0 {
        let node = FoldNode {
            children: remove_at(&fold.children, fold.start, row, depth - 1, recursive),
            ..forest.nodes[i].clone()
        };
        return forest.replaced(i, node);
    }
    if recursive {
        return forest.splice(i, i + 1, &[], origin);
    }
    let children: Vec<FoldNode> = (0..fold.children.len())
        .map(|k| {
            let child = fold.children.node_at(k, fold.start);
            if fold.level && !child.level {
                FoldNode {
                    level: true,
                    ..child
                }
            } else {
                child
            }
        })
        .collect();
    forest.splice(i, i + 1, &children, origin)
}

/// `zo`, `zO`, `zc` and `zC` over rows `first` to `last`, as Vim's `opFoldRange()`.
pub fn operate_range(
    forest: &Forest,
    first: usize,
    last: usize,
    opening: bool,
    recurse: bool,
    foldlevel: usize,
    enabled: bool,
) -> (Forest, bool) {
    let mut result = forest.clone();
    let mut found = false;
    let mut row = first;
    while row <= last {
        let mut next = row;
        let settled = settle(&result, foldlevel);
        if opening && !recurse && enabled {
            next = closed_at(&settled, row).map_or(row, |r| r.end);
        }
        let step = set_manual(&settled, row, opening, recurse, foldlevel);
        result = step.forest;
        found |= step.found;
        if !opening && !recurse && enabled {
            next = closed_at(&settle(&result, foldlevel), row).map_or(row, |r| r.end);
        }
        row = next + 1;
    }
    (result, found)
}

/// `zd` and `zD` over rows `first` to `last`: deletes the fold shown at each row, then goes on after it. Vim keeps
/// counting depth from one row to the next here, which shows when a later fold follows 'foldlevel'.
pub fn remove_range(
    forest: &Forest,
    first: usize,
    last: usize,
    recursive: bool,
    foldlevel: usize,
) -> Forest {
    let mut result = forest.clone();
    let mut level = 0usize;
    let mut row = first;
    while row <= last {
        let mut gap = result.clone();
        let mut origin = 0isize;
        let mut use_level = false;
        let mut target_end: Option<isize> = None;
        let mut depth: isize = -1;
        while let Some(i) = gap.sibling_at(origin, row_of(row)) {
            let fold = gap.node_at(i, origin);
            target_end = Some(fold.end);
            depth += 1;
            let closed = if use_level || fold.level {
                use_level = true;
                level >= foldlevel
            } else {
                fold.closed
            };
            if closed && fold.hides() {
                break;
            }
            level += 1;
            origin = fold.start;
            gap = fold.children;
        }
        let Some(end) = target_end else {
            row += 1;
            continue;
        };
        result = remove_at(&result, 0, row_of(row), depth as usize, recursive);
        row = to_row(end) + 1;
    }
    result
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TransportOptions {
    /// The edit splits a line, so the line keeps its identity above the new ones, instead of putting lines before it.
    pub split: bool,
    /// Insert mode, where a line appended below a fold's last line joins the fold.
    pub insert: bool,
    /// The edit joins lines, so the first line keeps its identity and the ones joined onto it go.
    pub joining: bool,
    /// The edit deletes exactly these rows.
    pub deleted_rows: Option<RowRange>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdjustAmount {
    Delete,
    Shift(isize),
}

/// Moves folds for lines that were inserted or deleted, as Vim's `foldMarkAdjust()`. Rows `first_row` to `last_row` are the
/// ones affected: with `AdjustAmount::Delete` they were deleted, folds inside them go and the rest shrink; otherwise they
/// move down by the amount. Rows after `last_row` move by `amount_after`, and `None` reaches the end of the buffer.
/// `insert` is Insert mode, where a line appended right below a fold joins it.
pub fn mark_adjust(
    forest: &Forest,
    first_row: usize,
    last_row: Option<usize>,
    amount: AdjustAmount,
    amount_after: isize,
    insert: bool,
) -> Forest {
    let mut line1 = row_of(first_row);
    let mut line2 = last_row.map_or(UNBOUNDED, row_of);
    if amount == AdjustAmount::Delete && line2 >= line1 && line2 - line1 >= -amount_after {
        line2 = line1 - amount_after - 1;
    }
    if line2 < line1 {
        line2 = line1;
    }
    let append_in_insert = insert && amount == AdjustAmount::Shift(1) && line2 == UNBOUNDED;
    if append_in_insert {
        line1 -= 1;
    }
    adjust_rows(
        forest,
        0,
        &Adjust {
            line1,
            line2,
            amount,
            amount_after,
            append_in_insert,
        },
    )
}

struct Adjust {
    line1: isize,
    line2: isize,
    amount: AdjustAmount,
    amount_after: isize,
    append_in_insert: bool,
}

fn adjust_rows(forest: &Forest, origin: isize, a: &Adjust) -> Forest {
    let count = forest.len();
    let lo = forest.first_ending_at_or_after(origin, a.line1);
    if lo == count {
        return forest.clone();
    }
    let top = if a.append_in_insert {
        a.line1 + 1
    } else {
        a.line1
    };
    let inner = |fold: &FoldNode| adjust_rows(&fold.children, fold.start, a);
    let mut items: Vec<FoldNode> = Vec::new();
    let mut i = lo;
    if forest.start_at(i, origin) < top {
        let fold = forest.node_at(i, origin);
        let end = if fold.end <= a.line2 {
            match a.amount {
                AdjustAmount::Delete => a.line1 - 1,
                AdjustAmount::Shift(by) => fold.end + by,
            }
        } else {
            fold.end + a.amount_after
        };
        let children = inner(&fold);
        items.push(FoldNode {
            end,
            children,
            ..fold
        });
        i += 1;
    }
    let inside = i.max(forest.first_ending_at_or_after(origin, a.line2 + 1));
    let mut after = inside;
    let mut straddling: Option<FoldNode> = None;
    if after < count && forest.start_at(after, origin) <= a.line2 {
        let fold = forest.node_at(after, origin);
        let children = inner(&fold);
        let width_below = fold.end - a.line2 - 1;
        straddling = Some(resized(
            &FoldNode { children, ..fold },
            a.line1,
            a.line1 + width_below,
        ));
        after += 1;
    }
    if let AdjustAmount::Shift(by) = a.amount {
        if after == count && straddling.is_none() {
            let placed = items.len();
            return forest
                .splice(lo, i, &items, origin)
                .shifted_from(lo + placed, by);
        }
        for k in i..inside {
            items.push(moved(&forest.node_at(k, origin), by));
        }
    }
    items.extend(straddling);
    let placed = items.len();
    forest
        .splice(lo, after, &items, origin)
        .shifted_from(lo + placed, a.amount_after)
}

/// Rows `top` to `bottom` deleted.
pub fn delete_rows(forest: &Forest, top: usize, bottom: usize) -> Forest {
    mark_adjust(
        forest,
        top,
        Some(bottom),
        AdjustAmount::Delete,
        row_of(top) - row_of(bottom) - 1,
        false,
    )
}

/// Moves folds through an edit. Folds whose lines were all deleted disappear.
pub fn transport_folds(forest: &Forest, edit: &Edit, options: TransportOptions) -> Forest {
    let Edit {
        start,
        end,
        new_end,
        ..
    } = *edit;
    if let Some(del) = options.deleted_rows {
        return delete_rows(forest, del.start, del.end);
    }
    if start.row == end.row && start.col == end.col && new_end.row > start.row {
        let before = if start.col == 0 && !options.split {
            start.row
        } else {
            start.row + 1
        };
        return mark_adjust(
            forest,
            before,
            None,
            AdjustAmount::Shift(row_of(new_end.row - start.row)),
            0,
            options.insert,
        );
    }
    let pure_delete = new_end.row == start.row && new_end.col == start.col && end.row > start.row;
    if options.joining && end.row > start.row && new_end.row == start.row {
        return delete_rows(forest, start.row + 1, end.row);
    }
    if start.col == 0 && end.col == 0 && new_end.col == 0 && new_end.row < end.row {
        return delete_rows(forest, new_end.row, end.row - 1);
    }
    if start.row == end.row && new_end.row == end.row {
        return forest.clone();
    }
    let first_gone = if start.col == 0 && end.col == 0 {
        row_of(start.row)
    } else {
        row_of(start.row) + 1
    };
    let last_gone = if end.col == 0 {
        row_of(end.row) - 1
    } else {
        row_of(end.row)
    };
    let gone = pure_delete.then_some((first_gone, last_gone));
    transport_level(forest, 0, edit, gone)
}

fn transport_level(
    forest: &Forest,
    origin: isize,
    edit: &Edit,
    gone: Option<(isize, isize)>,
) -> Forest {
    let lo = forest.first_ending_at_or_after(origin, row_of(edit.start.row));
    if lo == forest.len() {
        return forest.clone();
    }
    let hi = (forest.last_starting_by(origin, row_of(edit.end.row)) + 1).max(lo as isize) as usize;
    let mut items = Vec::new();
    for i in lo..hi {
        let fold = forest.node_at(i, origin);
        if gone.is_some_and(|(first, last)| fold.start >= first && fold.end <= last) {
            continue;
        }
        let start = row_of(transport_row(edit, to_row(fold.start)));
        let end = row_of(transport_row(edit, to_row(fold.end)));
        if end < start {
            continue;
        }
        let children = transport_level(&fold.children, fold.start, edit, gone);
        items.push(resized(&FoldNode { children, ..fold }, start, end));
    }
    let placed = items.len();
    forest
        .splice(lo, hi, &items, origin)
        .shifted_from(lo + placed, row_of(edit.new_end.row) - row_of(edit.end.row))
}

/// Marks each one-line fold on rows `from` to `to` tall when `wide` says its line is, as `Span::tall` describes.
pub fn mark_tall(forest: &Forest, from: usize, to: usize, wide: &dyn Fn(usize) -> bool) -> Forest {
    mark_level(forest, 0, row_of(from), row_of(to), wide)
}

fn mark_level(
    forest: &Forest,
    origin: isize,
    from: isize,
    to: isize,
    wide: &dyn Fn(usize) -> bool,
) -> Forest {
    let hi = usize::try_from(forest.last_starting_by(origin, to) + 1).unwrap_or(0);
    let mut nodes: Option<Vec<FoldNode>> = None;
    for i in forest.first_ending_at_or_after(origin, from)..hi {
        let node = &forest.nodes[i];
        let start = forest.start_at(i, origin);
        let children = mark_level(&node.children, start, from, to, wide);
        let tall = node.end == node.start && wide(to_row(start));
        if children.same_as(&node.children) && tall == node.tall {
            continue;
        }
        nodes.get_or_insert_with(|| forest.nodes.to_vec())[i] = FoldNode {
            tall,
            children,
            ..node.clone()
        };
    }
    nodes.map_or_else(|| forest.clone(), |nodes| forest.with_nodes(nodes))
}

/// Folds for 'foldmethod=indent': each run of lines indented at least `n` shiftwidths is a fold at depth `n - 1`.
pub fn indent_folds(
    lines: &[String],
    shiftwidth: usize,
    tabstop: usize,
    closed_from: usize,
) -> Forest {
    folds_from_indent_levels(
        &GapBuffer::new(&indent_levels(lines, shiftwidth, tabstop)),
        closed_from,
    )
}

/// The indent level of each line in shiftwidths, or -1 for a blank line, as 'foldmethod=indent' sees it.
pub fn indent_levels(lines: &[String], shiftwidth: usize, tabstop: usize) -> Vec<i32> {
    lines
        .iter()
        .map(|line| indent_level(line, shiftwidth, tabstop))
        .collect()
}

pub fn indent_level(line: &str, shiftwidth: usize, tabstop: usize) -> i32 {
    match indent_width(line, tabstop) {
        None => -1,
        Some(indent) => (indent / shiftwidth.max(1)) as i32,
    }
}

/// The indent folds for lines with the given `indent_levels`, where a blank line takes the lower of its neighbours.
pub fn folds_from_indent_levels(levels: &GapBuffer, closed_from: usize) -> Forest {
    let last = levels.len() as isize - 1;
    Forest::from_nodes(runs(
        &effective_levels(levels, 0, last),
        &Runs {
            offset: 0,
            level: 1,
            from: 0,
            to: last,
            closed_from: row_of(closed_from),
            origin: 0,
        },
    ))
}

#[derive(Debug, Clone)]
pub struct IndentUpdate {
    pub forest: Forest,
    /// The rows whose folds were built again, when some were.
    pub rebuilt: Option<RowRange>,
}

struct IndentRebuild<'a> {
    levels: &'a GapBuffer,
    top: isize,
    bottom: isize,
    count: isize,
    lowest: i32,
    end: isize,
    closed_from: usize,
    rebuilt: Option<(isize, isize)>,
}

impl IndentRebuild<'_> {
    fn update(&mut self, siblings: &Forest, origin: isize, level: i32, parent: Flag) -> Forest {
        let from = siblings.first_ending_at_or_after(origin, self.top - 1);
        let to =
            (siblings.last_starting_by(origin, self.bottom + 1) + 1).max(from as isize) as usize;
        if to - from == 1 {
            let only = siblings.node_at(from, origin);
            if only.start < self.top
                && only.end > self.bottom
                && only.end < self.count
                && self.lowest >= level
            {
                let children = self.update(&only.children, only.start, level + 1, only.flag());
                if children.same_as(&only.children) {
                    return siblings.clone();
                }
                let node = FoldNode {
                    children,
                    ..siblings.nodes[from].clone()
                };
                return siblings.replaced(from, node);
            }
        }
        let start = self.top.min(if from < to {
            siblings.start_at(from, origin)
        } else {
            self.top
        });
        let last = (self.count - 1).min(self.bottom.max(if from < to {
            siblings.end_at(to - 1, origin)
        } else {
            self.bottom
        }));
        let fresh = Forest::from_nodes(runs(
            &effective_levels(self.levels, start, last),
            &Runs {
                offset: start,
                level,
                from: start,
                to: last,
                closed_from: row_of(self.closed_from),
                origin,
            },
        ));
        let reached = siblings.between(from, to);
        let before = (from > 0).then(|| siblings.nodes[from - 1].flag());
        let kept = keep_state_at(
            &fresh,
            &reached,
            origin,
            &Inheritance {
                depth: level as isize - 1,
                closed_from: Some(self.closed_from),
                parent,
                before,
                bottom: self.end - 1,
            },
        );
        if kept.same_as(&reached) {
            return siblings.clone();
        }
        self.rebuilt = Some(self.rebuilt.map_or((start, last), |(low, high)| {
            (low.min(start), high.max(last))
        }));
        let items: Vec<FoldNode> = (0..kept.len()).map(|i| kept.node_at(i, origin)).collect();
        siblings.splice(from, to, &items, origin)
    }
}

/// The indent folds for `levels`, given `previous`, the folds before rows `first` to `end - 1` changed, moved with
/// the rows below them. Only the folds that reach the changed rows are built again, and those keep or take their
/// state as `keep_state` does. Gives `previous` itself when the folds come out as they were.
pub fn update_indent_folds(
    previous: &Forest,
    levels: &GapBuffer,
    first: usize,
    end: usize,
    closed_from: usize,
) -> IndentUpdate {
    let count = levels.len() as isize;
    if count == 0 {
        return IndentUpdate {
            forest: if previous.is_empty() {
                previous.clone()
            } else {
                empty_forest()
            },
            rebuilt: None,
        };
    }
    let (first, end) = (row_of(first), row_of(end));
    // Only the folds that reach rows `top` to `bottom` or the row on either side can change. Those rows take in the
    // blank lines next to the change, since a blank line takes its level from the lines around it.
    let mut top = first.min(count - 1);
    let mut bottom = (count - 1).min(end.max(first));
    while top > 0 && level_at_row(levels, top - 1) == -1 {
        top -= 1;
    }
    while bottom < count - 1 && level_at_row(levels, bottom + 1) == -1 {
        bottom += 1;
    }
    let lowest = effective_levels(levels, top, bottom)
        .into_iter()
        .min()
        .unwrap_or(i32::MAX);
    let mut rebuild = IndentRebuild {
        levels,
        top,
        bottom,
        count,
        lowest,
        end,
        closed_from,
        rebuilt: None,
    };
    let forest = rebuild.update(previous, 0, 1, Flag::Level);
    IndentUpdate {
        forest,
        rebuilt: rebuild.rebuilt.map(|(start, end)| RowRange {
            start: to_row(start),
            end: to_row(end),
        }),
    }
}

fn level_at_row(levels: &GapBuffer, row: isize) -> i32 {
    usize::try_from(row)
        .ok()
        .and_then(|row| levels.get(row))
        .unwrap_or(0)
}

/// The levels of rows `from` to `to` with each blank line given the lower level of the lines around its run.
fn effective_levels(levels: &GapBuffer, from: isize, to: isize) -> Vec<i32> {
    let mut result = vec![0; usize::try_from(to - from + 1).unwrap_or(0)];
    let length = levels.len() as isize;
    let mut row = from;
    while row <= to {
        let level = level_at_row(levels, row);
        if level != -1 {
            result[to_row(row - from)] = level;
            row += 1;
            continue;
        }
        let mut above = row;
        while above > 0 && level_at_row(levels, above - 1) == -1 {
            above -= 1;
        }
        let mut below = row;
        while below + 1 < length && level_at_row(levels, below + 1) == -1 {
            below += 1;
        }
        let blank = (if above > 0 {
            level_at_row(levels, above - 1)
        } else {
            0
        })
        .min(if below + 1 < length {
            level_at_row(levels, below + 1)
        } else {
            0
        });
        let last = below.min(to);
        result[to_row(row - from)..=to_row(last - from)].fill(blank);
        row = last + 1;
    }
    result
}

/// The width of a line's leading blanks, or `None` when the line is blank.
fn indent_width(line: &str, tabstop: usize) -> Option<usize> {
    let tabstop = tabstop.max(1);
    let mut width = 0usize;
    for b in line.bytes() {
        if b == b' ' {
            width += 1;
        } else if b == b'\t' {
            width += tabstop - (width % tabstop);
        } else if b > 32 && b < 127 {
            return Some(width);
        } else {
            return (!line.trim().is_empty()).then_some(width);
        }
    }
    None
}

struct Runs {
    /// The row of `levels` that the first level belongs to.
    offset: isize,
    level: i32,
    from: isize,
    to: isize,
    closed_from: isize,
    origin: isize,
}

/// The folds at depth `level - 1` over rows `from` to `to`, whose levels start at row `offset` of `levels`, with their
/// rows counted from `origin`.
fn runs(levels: &[i32], r: &Runs) -> Vec<FoldNode> {
    let level_of = |row: isize| levels[to_row(row - r.offset)];
    let mut result = Vec::new();
    let mut row = r.from;
    while row <= r.to {
        if level_of(row) < r.level {
            row += 1;
            continue;
        }
        let start = row;
        while row < r.to && level_of(row + 1) >= r.level {
            row += 1;
        }
        result.push(FoldNode {
            start: start - r.origin,
            end: row - r.origin,
            closed: r.level as isize > r.closed_from,
            level: true,
            tall: false,
            children: Forest::from_nodes(runs(
                levels,
                &Runs {
                    level: r.level + 1,
                    from: start,
                    to: row,
                    origin: start,
                    ..*r
                },
            )),
        });
        row += 1;
    }
    result
}

struct Level {
    start: usize,
    children: Vec<Fold>,
}

/// Folds for 'foldmethod=marker', from each line's level as Vim's `foldlevelMarker()` works it out: `{{{` starts a fold
/// one level deeper and `}}}` ends the innermost one after its line; `{{{N` puts its line at level N and starts a fold
/// there at every level from the one it was at, or a new one at level N; `}}}N` puts its line at level N and ends the
/// folds below level N after it. A marker numbered 0 does nothing.
pub fn marker_folds(lines: &[String], markers: &str, closed_from: usize) -> Forest {
    fn finish(root: &mut Vec<Level>, end: usize, closed_from: usize) {
        let Some(top) = root.pop() else { return };
        let depth = root.len().saturating_sub(1);
        if let Some(parent) = root.last_mut() {
            parent.children.push(Fold {
                start: top.start,
                end,
                closed: depth >= closed_from,
                level: true,
                tall: false,
                children: top.children,
            });
        }
    }
    let mut parts = markers.split(',');
    let open_marker = parts.next().filter(|s| !s.is_empty()).unwrap_or("{{{");
    let shut_marker = parts.next().filter(|s| !s.is_empty()).unwrap_or("}}}");
    let mut root = vec![Level {
        start: 0,
        children: Vec::new(),
    }];
    let mut next = 0isize;
    for (row, line) in lines.iter().enumerate() {
        let start_level = next;
        let mut level = next;
        let mut starts = 0isize;
        let mut at = 0usize;
        while let Some((is_open, found, marker_len)) =
            next_marker(line, at, open_marker, shut_marker)
        {
            let digits_from = found + marker_len;
            let digits = line[digits_from..]
                .bytes()
                .take_while(u8::is_ascii_digit)
                .count();
            at = digits_from + digits;
            let n = line[digits_from..at].parse::<isize>().ok();
            if is_open {
                match n {
                    None => {
                        level += 1;
                        next += 1;
                        starts += 1;
                    }
                    Some(n) if n > 0 => {
                        level = n;
                        next = n;
                        starts = if n <= start_level { 1 } else { n - start_level };
                    }
                    Some(_) => {}
                }
            } else {
                match n {
                    None => next -= 1,
                    Some(n) if n > 0 => {
                        level = n;
                        next = (n - 1).min(start_level);
                    }
                    Some(_) => {}
                }
            }
        }
        next = next.max(0);
        let above = |root: &Vec<Level>| root.len() as isize - 1;
        while above(&root) > (level - starts).max(0) {
            finish(&mut root, row.saturating_sub(1), closed_from);
        }
        while above(&root) < level {
            root.push(Level {
                start: row,
                children: Vec::new(),
            });
        }
        while above(&root) > next {
            finish(&mut root, row, closed_from);
        }
    }
    while root.len() > 1 {
        finish(&mut root, lines.len().saturating_sub(1), closed_from);
    }
    from_folds(&root.pop().map(|top| top.children).unwrap_or_default())
}

/// The first marker in `line` at or after byte `from`: whether it opens a fold, where it starts and how long it is.
fn next_marker(line: &str, from: usize, open: &str, shut: &str) -> Option<(bool, usize, usize)> {
    let rest = &line[from..];
    match (rest.find(open), rest.find(shut)) {
        (Some(o), Some(s)) if o <= s => Some((true, from + o, open.len())),
        (_, Some(s)) => Some((false, from + s, shut.len())),
        (Some(o), None) => Some((true, from + o, open.len())),
        (None, None) => None,
    }
}

/// A fold's state as Vim's `fd_flags`: following 'foldlevel', or opened or closed by hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flag {
    Level,
    Open,
    Closed,
}

fn flag_of(closed: bool, level: bool) -> Flag {
    if level {
        Flag::Level
    } else if closed {
        Flag::Closed
    } else {
        Flag::Open
    }
}

/// Keeps the open or closed state of folds that survive a recomputation, as Vim's `foldUpdateIEMS()` does: a new fold
/// takes the state of the first fold before it at the same depth, inside the same fold, that it overlaps or that ends
/// on the row above it. With `closed_from`, the depth from which 'foldlevel' closes folds, a fold with no such fold
/// before it is open inside a fold opened by hand, and otherwise takes the state of the fold before it among its
/// siblings, or of the fold around it when it is the first. Without `closed_from` it keeps the state it was given.
/// `bottom` is the last row that changed, where Vim stops looking down a new fold for one to take over.
/// Gives `previous` itself when the folds come out as they were, whichever of them are marked tall.
pub fn keep_state(
    next: &Forest,
    previous: &Forest,
    closed_from: Option<usize>,
    bottom: Option<usize>,
) -> Forest {
    keep_state_at(
        next,
        previous,
        0,
        &Inheritance {
            depth: 0,
            closed_from,
            parent: Flag::Level,
            before: None,
            bottom: bottom.map_or(UNBOUNDED, row_of),
        },
    )
}

struct Inheritance {
    depth: isize,
    closed_from: Option<usize>,
    parent: Flag,
    /// The state of the sibling before the first fold, when it is not rebuilt.
    before: Option<Flag>,
    /// The last row that changed.
    bottom: isize,
}

struct Rows<'a> {
    forest: &'a Forest,
    from: isize,
}

fn keep_state_at(
    next: &Forest,
    previous: &Forest,
    origin: isize,
    inheritance: &Inheritance,
) -> Forest {
    let kept = apply_state(
        &Rows {
            forest: next,
            from: origin,
        },
        &Rows {
            forest: previous,
            from: origin,
        },
        inheritance,
        (inheritance.depth, inheritance.parent, inheritance.before),
    );
    if same_forest_at(&kept, previous, origin, origin) {
        previous.clone()
    } else {
        kept
    }
}

fn apply_state(
    new: &Rows,
    old: &Rows,
    inheritance: &Inheritance,
    (depth, parent, before): (isize, Flag, Option<Flag>),
) -> Forest {
    let (forest, from) = (new.forest, new.from);
    let (closed_from, bottom) = (inheritance.closed_from, inheritance.bottom);
    let mut changed = false;
    let mut j = 0usize;
    let mut previous_flag = before;
    let mut nodes = Vec::with_capacity(forest.len());
    for (i, node) in forest.nodes.iter().enumerate() {
        let start = forest.start_at(i, from);
        let end = forest.end_at(i, from);
        while j < old.forest.len() && old.forest.end_at(j, old.from) < start - 1 {
            j += 1;
        }
        // foldUpdateIEMSRecurse() looks for a fold to take over on the first row where a fold inside starts, where the
        // fold ends, or where the change ends.
        let first_inside = if node.children.is_empty() {
            end + 1
        } else {
            node.children.start_at(0, start)
        };
        let looked = start.max(first_inside.min(end + 1).min(bottom));
        let takes_over = j < old.forest.len() && old.forest.start_at(j, old.from) <= looked;
        let mut closed = node.closed;
        let mut level = node.level;
        if takes_over {
            closed = old.forest.nodes[j].closed;
            level = old.forest.nodes[j].level;
        } else if let Some(closed_from) = closed_from {
            let inherited = if parent == Flag::Open {
                Flag::Open
            } else {
                previous_flag.unwrap_or(parent)
            };
            closed = if inherited == Flag::Level {
                depth >= row_of(closed_from)
            } else {
                inherited == Flag::Closed
            };
            level = inherited == Flag::Level;
        }
        // The other folds it covers are deleted with the folds inside them, except those that reach the row where it
        // stops looking, which foldMerge() merges into it.
        let stops = (end + 1).min(start.max(bottom) + 1);
        let mut inside: Vec<FoldNode> = Vec::new();
        let mut k = j;
        while k < old.forest.len() && old.forest.start_at(k, old.from) <= end {
            if (k == j && takes_over) || old.forest.end_at(k, old.from) >= stops {
                let children = &old.forest.nodes[k].children;
                let child_start = old.forest.start_at(k, old.from);
                inside.extend((0..children.len()).map(|c| children.node_at(c, child_start)));
            }
            k += 1;
        }
        while j < old.forest.len() && old.forest.end_at(j, old.from) <= end {
            j += 1;
        }
        let flag = flag_of(closed, level);
        previous_flag = Some(flag);
        let inside = Forest::at_origin(inside, start);
        let kept = apply_state(
            &Rows {
                forest: &node.children,
                from: start,
            },
            &Rows {
                forest: &inside,
                from: start,
            },
            inheritance,
            (depth + 1, flag, None),
        );
        // The folds inside one that follow 'foldlevel' follow it too, whatever state they had.
        let children = match closed_from {
            Some(closed_from) if level => following_level(&kept, depth + 1, closed_from),
            _ => kept,
        };
        if children.same_as(&node.children) && closed == node.closed && level == node.level {
            nodes.push(node.clone());
        } else {
            changed = true;
            nodes.push(FoldNode {
                closed,
                level,
                children,
                ..node.clone()
            });
        }
    }
    if changed {
        forest.with_nodes(nodes)
    } else {
        forest.clone()
    }
}

/// The folds, whose outermost ones are at depth `depth`, each in the state 'foldlevel' gives it.
fn following_level(forest: &Forest, depth: isize, closed_from: usize) -> Forest {
    let mut changed = false;
    let nodes: Vec<FoldNode> = forest
        .nodes
        .iter()
        .map(|node| {
            let closed = depth >= row_of(closed_from);
            let children = following_level(&node.children, depth + 1, closed_from);
            if closed == node.closed && children.same_as(&node.children) {
                return node.clone();
            }
            changed = true;
            FoldNode {
                closed,
                children,
                ..node.clone()
            }
        })
        .collect();
    if changed {
        forest.with_nodes(nodes)
    } else {
        forest.clone()
    }
}

/// Whether two forests hold the same folds in the same states.
pub fn same_forest(a: &Forest, b: &Forest) -> bool {
    same_forest_at(a, b, 0, 0)
}

/// Whether two forests whose rows count from `origin` and `b_origin` hold the same folds in the same states.
fn same_forest_at(a: &Forest, b: &Forest, origin: isize, b_origin: isize) -> bool {
    if a.same_as(b) && origin == b_origin {
        return true;
    }
    if a.len() != b.len() {
        return false;
    }
    (0..a.len()).all(|i| {
        let (x, y) = (&a.nodes[i], &b.nodes[i]);
        let (start, y_start) = (a.start_at(i, origin), b.start_at(i, b_origin));
        if start != y_start || a.end_at(i, origin) != b.end_at(i, b_origin) {
            return false;
        }
        x.closed == y.closed
            && x.level == y.level
            && same_forest_at(&x.children, &y.children, start, y_start)
    })
}

/// `zj`, `zk`, `]z` and `[z` as Vim's `foldMoveTo()`: `siblings` moves to the start of the next fold or the end of the
/// previous one at the deepest level that has one, otherwise to the end or start of the open fold around `row`. Returns
/// `None` when the first step does not move.
pub fn move_to(
    forest: &Forest,
    row: usize,
    siblings: bool,
    forward: bool,
    count: usize,
) -> Option<usize> {
    let mut current = row_of(row);
    let mut stepped = false;
    for _ in 0..count {
        let mut found = current;
        let mut level = forest.clone();
        let mut origin = 0isize;
        loop {
            let length = level.len() as isize;
            let mut index = level.first_ending_at_or_after(origin, current) as isize;
            if index == length {
                index = -1;
            }
            let inside = index != -1 && level.start_at(index as usize, origin) <= current;
            let mut last = false;
            if !inside {
                if !siblings || length == 0 {
                    break;
                }
                if index == -1 {
                    index = length;
                }
                if forward {
                    if index >= length {
                        break;
                    }
                    index -= 1;
                } else if index == 0 {
                    break;
                }
                last = true;
            }
            let fold = (0..length)
                .contains(&index)
                .then(|| level.node_at(index as usize, origin));
            if !last && let Some(fold) = &fold {
                if fold.closed && fold.hides() {
                    last = true;
                }
                if last && !siblings {
                    break;
                }
            }
            if siblings {
                if forward {
                    if index + 1 < length {
                        let next = level.start_at((index + 1) as usize, origin);
                        if next > current {
                            found = next;
                        }
                    }
                } else if index >= 1 {
                    let previous = level.end_at((index - 1) as usize, origin);
                    if previous < current {
                        found = previous;
                    }
                }
            } else if let Some(fold) = &fold {
                if forward {
                    if fold.end > current {
                        found = fold.end;
                    }
                } else if fold.start < current {
                    found = fold.start;
                }
            }
            let Some(fold) = fold else { break };
            if last {
                break;
            }
            origin = fold.start;
            level = fold.children;
        }
        if found == current {
            break;
        }
        current = found;
        stepped = true;
    }
    stepped.then(|| to_row(current))
}
