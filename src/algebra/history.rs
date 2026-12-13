use std::collections::{BTreeMap, HashSet};

use crate::algebra::patch::{
    Change, Edit, Patch, compose, empty_patch, invert, transport, transport_in_place,
};
use crate::pos::Pos;

/// Rows a command saved for undo before changing them, as Vim's `u_save()` does: `size` rows from `top`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UndoSave {
    pub top: usize,
    pub size: usize,
    /// The buffer's line count when the rows were saved.
    pub line_count: usize,
}

#[derive(Debug, Clone)]
pub struct HistoryNode<M = ()> {
    pub seq: usize,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    /// The patch from the parent's state to this one.
    pub patch: Vec<Change>,
    /// Where the cursor was before the change, restored by undo.
    pub cursor: Pos,
    /// The marks as they were before the change.
    pub marks: Option<M>,
    /// The rows saved for undo, oldest first.
    pub saves: Option<Vec<UndoSave>>,
    /// How many rows each save covers in this state, found on the first undo from it.
    pub saved_sizes: Option<Vec<usize>>,
    pub time: u64,
    /// The child that redo goes to: the one most recently undone or created.
    pub redo_child: Option<usize>,
}

/// The history as it was at one moment, for `restore` to return to.
#[derive(Debug, Clone, Copy)]
pub struct Checkpoint {
    pub current: usize,
    pub patch_len: usize,
    pub last_new_len: usize,
    pub last_seq: usize,
    id: u64,
}

/// A state whose redo child changed since the open checkpoint, with the child it had before.
type RedoChange = (usize, Option<usize>);

#[derive(Debug, Clone)]
struct OpenCheckpoint {
    id: u64,
    redo_children: Vec<RedoChange>,
}

/// Rows from `from` up to but not including `to` whose changes start at `at` once an edit is transported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Anchor {
    pub from: usize,
    pub to: usize,
    pub at: Pos,
}

/// One change crossed on a step through the history: the node seq that made it and the patch that undoes or redoes it.
#[derive(Debug, Clone)]
pub struct Hop {
    pub node_seq: usize,
    pub patch: Patch,
    /// The hop goes from `node_seq` to its parent.
    pub undo: bool,
}

/// A step through the history: the changes it crosses in order, their composed patch, and the node seq it reaches.
#[derive(Debug, Clone)]
pub struct Step {
    pub hops: Vec<Hop>,
    pub patch: Patch,
    pub node_seq: usize,
}

fn make_step(hops: Vec<Hop>, node_seq: usize) -> Step {
    let mut patch = empty_patch();
    for hop in &hops {
        patch = compose(&patch, &hop.patch);
    }
    Step {
        hops,
        patch,
        node_seq,
    }
}

/// Vim's undo tree, backed by a `BTreeMap<usize, HistoryNode<M>>` keyed by sequence number.
///
/// Using `BTreeMap` keeps sequence numbers in insertion/chronological order without cyclic
/// pointers, making `step_time`, `limit`, `checkpoint`, and `restore` straightforward and safe.
#[derive(Debug, Clone)]
pub struct History<M = ()> {
    pub root: usize,
    pub current: usize,
    nodes: BTreeMap<usize, HistoryNode<M>>,
    last_seq: usize,
    open_checkpoint: Option<OpenCheckpoint>,
    next_checkpoint_id: u64,
}

impl<M> Default for History<M> {
    fn default() -> Self {
        Self::new()
    }
}

impl<M> History<M> {
    pub fn new() -> Self {
        let root_node = HistoryNode {
            seq: 0,
            parent: None,
            children: Vec::new(),
            patch: Vec::new(),
            cursor: Pos::new(0, 0),
            marks: None,
            saves: None,
            saved_sizes: None,
            time: 0,
            redo_child: None,
        };
        let mut nodes = BTreeMap::new();
        nodes.insert(0, root_node);
        Self {
            root: 0,
            current: 0,
            nodes,
            last_seq: 0,
            open_checkpoint: None,
            next_checkpoint_id: 0,
        }
    }

    pub fn seq(&self) -> usize {
        self.current
    }

    pub fn max_seq(&self) -> usize {
        self.last_seq
    }

    pub fn current_node(&self) -> &HistoryNode<M> {
        &self.nodes[&self.current]
    }

    pub fn current_node_mut(&mut self) -> &mut HistoryNode<M> {
        self.nodes
            .get_mut(&self.current)
            .expect("current node always exists")
    }

    pub fn node(&self, seq: usize) -> Option<&HistoryNode<M>> {
        self.nodes.get(&seq)
    }

    pub fn node_mut(&mut self, seq: usize) -> Option<&mut HistoryNode<M>> {
        self.nodes.get_mut(&seq)
    }

    /// Starts a new state after the current one; later changes are added to it with `record`.
    pub fn commit(&mut self, cursor: Pos, time: u64, marks: Option<M>) -> usize {
        self.last_seq += 1;
        let seq = self.last_seq;
        let parent = self.current;
        let node = HistoryNode {
            seq,
            parent: Some(parent),
            children: Vec::new(),
            patch: Vec::new(),
            cursor,
            marks,
            saves: None,
            saved_sizes: None,
            time,
            redo_child: None,
        };
        if let Some(p) = self.nodes.get_mut(&parent) {
            p.children.push(seq);
        }
        self.set_redo_child(parent, seq);
        self.nodes.insert(seq, node);
        self.current = seq;
        seq
    }

    /// Adds a change to the newest state, merging it into the previous change when it continues an insertion.
    pub fn record(&mut self, change: Change) {
        let Some(node) = self.nodes.get_mut(&self.current) else {
            return;
        };
        if node.parent.is_none() {
            return;
        }
        if let Some(last) = node.patch.last_mut()
            && last.old_text.is_empty()
            && change.old_text.is_empty()
            && crate::doc::end_of_inserted(last.start, &last.new_text) == change.start
        {
            last.new_text.push_str(&change.new_text);
            return;
        }
        node.patch.push(change);
    }

    /// Notes that the newest state's command saved `size` rows from `top` for undo, in a buffer of `line_count` rows.
    pub fn save(&mut self, top: usize, size: usize, line_count: usize) {
        let Some(node) = self.nodes.get_mut(&self.current) else {
            return;
        };
        if node.parent.is_none() {
            return;
        }
        let saves = node.saves.get_or_insert_with(Vec::new);
        if size == 1 && !saves.is_empty() {
            let len = saves.len();
            for i in 0..10.min(len) {
                let index = len - 1 - i;
                let entry = saves[index];
                let reaches_end = entry.top + entry.size + 1 > entry.line_count;
                let size_kept = if reaches_end {
                    entry.top + entry.size + 1 == line_count + 1
                } else {
                    saves.get(index + 1).map_or(line_count, |s| s.line_count) == entry.line_count
                };
                if !size_kept
                    || (entry.size > 1 && top >= entry.top && top + 2 <= entry.top + entry.size + 1)
                {
                    break;
                }
                if entry.size == 1 && entry.top == top {
                    if i > 0 {
                        let mut moved = saves.remove(index);
                        moved.line_count = line_count;
                        saves.push(moved);
                    }
                    return;
                }
            }
        }
        saves.push(UndoSave {
            top,
            size,
            line_count,
        });
    }

    /// The history as it is now, for `restore` to return to until `release` or the next checkpoint.
    pub fn checkpoint(&mut self) -> Checkpoint {
        let id = self.next_checkpoint_id;
        self.next_checkpoint_id += 1;
        self.open_checkpoint = Some(OpenCheckpoint {
            id,
            redo_children: Vec::new(),
        });
        let current = &self.nodes[&self.current];
        Checkpoint {
            current: self.current,
            patch_len: current.patch.len(),
            last_new_len: current.patch.last().map_or(0, |c| c.new_text.len()),
            last_seq: self.last_seq,
            id,
        }
    }

    /// Forgets every state and change made since `checkpoint`, and puts back the state redo goes to from each state,
    /// for a command that failed halfway. It does nothing when `'undolevels'` has since dropped the state the
    /// checkpoint was taken in.
    pub fn restore(&mut self, checkpoint: &Checkpoint) {
        if !self.nodes.contains_key(&checkpoint.current) {
            return;
        }
        let to_drop: Vec<usize> = self
            .nodes
            .keys()
            .copied()
            .filter(|&seq| seq > checkpoint.last_seq)
            .collect();
        for seq in to_drop {
            if self.nodes.contains_key(&seq) {
                self.drop_node(seq);
            }
        }
        if let Some(open) = self.open_checkpoint.take()
            && open.id == checkpoint.id
        {
            for (seq, child) in open.redo_children.into_iter().rev() {
                if let Some(node) = self.nodes.get_mut(&seq) {
                    node.redo_child = child;
                }
            }
        }
        self.last_seq = checkpoint.last_seq;
        self.current = checkpoint.current;
        if let Some(node) = self.nodes.get_mut(&self.current) {
            node.patch.truncate(checkpoint.patch_len);
            if let Some(last) = node.patch.last_mut() {
                last.new_text.truncate(checkpoint.last_new_len);
            }
        }
    }

    /// Stops keeping what the open checkpoint needs, once the work it guarded has succeeded.
    pub fn release(&mut self) {
        self.open_checkpoint = None;
    }

    fn set_redo_child(&mut self, node: usize, child: usize) {
        let Some(entry) = self.nodes.get_mut(&node) else {
            return;
        };
        let previous = entry.redo_child.replace(child);
        if let Some(open) = self.open_checkpoint.as_mut() {
            open.redo_children.push((node, previous));
        }
    }

    /// Moves every recorded change and cursor through an edit made outside the history, such as a host adding rows
    /// above the text the changes touched, and lets `move_marks` move the marks saved with each state. The edit must
    /// not touch that text in any state. A change that starts on one of `anchor`'s rows starts at `anchor.at`
    /// instead: a line put below a row starts at that row's end, which is the end of the last row the edit puts in
    /// when the edit replaces that row or adds rows after it.
    pub fn transport(
        &mut self,
        edit: &Edit,
        mut move_marks: Option<&mut dyn FnMut(&mut M)>,
        anchor: Option<Anchor>,
    ) {
        let added = edit.new_end.row as isize - edit.end.row as isize;
        let shift = |row: usize| (row as isize + added).max(0) as usize;
        let anchored = |pos: Pos| anchor.filter(|a| pos.row >= a.from && pos.row < a.to);
        for node in self.nodes.values_mut() {
            transport_in_place(edit, &mut node.cursor);
            if let Some(marks) = node.marks.as_mut()
                && let Some(f) = move_marks.as_mut()
            {
                f(marks);
            }
            for change in &mut node.patch {
                change.start = match anchored(change.start) {
                    Some(a) => a.at,
                    None => transport(edit, change.start).pos,
                };
            }
            if let Some(saves) = node.saves.as_mut() {
                for save in saves {
                    if save.top >= edit.end.row {
                        save.top = shift(save.top);
                    }
                    save.line_count = shift(save.line_count);
                }
            }
        }
    }

    /// Whether a recorded change satisfies `test`.
    pub fn some_change(&self, mut test: impl FnMut(&Change) -> bool) -> bool {
        self.nodes
            .values()
            .any(|node| node.patch.iter().any(&mut test))
    }

    pub fn undo(&mut self) -> Option<Step> {
        let node_seq = self.current;
        let parent = self.nodes[&node_seq].parent?;
        let patch = invert(&self.nodes[&node_seq].patch);
        self.set_redo_child(parent, node_seq);
        self.current = parent;
        Some(make_step(
            vec![Hop {
                node_seq,
                patch,
                undo: true,
            }],
            node_seq,
        ))
    }

    pub fn redo(&mut self) -> Option<Step> {
        let current = &self.nodes[&self.current];
        let child = current
            .redo_child
            .or_else(|| current.children.last().copied())?;
        let patch = self.nodes[&child].patch.clone();
        self.current = child;
        Some(make_step(
            vec![Hop {
                node_seq: child,
                patch,
                undo: false,
            }],
            child,
        ))
    }

    /// The changes that turn the current state into state `seq`, and moves there.
    pub fn goto(&mut self, seq: usize) -> Option<Step> {
        if !self.nodes.contains_key(&seq) {
            return None;
        }
        let hops = self.path(self.current, seq);
        let mut cursor = seq;
        while let Some(parent) = self.nodes[&cursor].parent {
            self.set_redo_child(parent, cursor);
            cursor = parent;
        }
        self.current = seq;
        Some(make_step(hops, seq))
    }

    /// Moves `delta` states through time by sequence number, the way `g-` and `g+` do.
    pub fn step_time(&mut self, delta: isize) -> Option<Step> {
        let seqs: Vec<usize> = self.nodes.keys().copied().collect();
        let index = seqs.iter().position(|&s| s == self.current)?;
        let target_idx =
            (index as isize + delta).clamp(0, seqs.len().saturating_sub(1) as isize) as usize;
        let seq = seqs[target_idx];
        if seq == self.current {
            return None;
        }
        self.goto(seq)
    }

    /// The newest state made at or before `time`, or the oldest state kept when every change is newer.
    pub fn seq_at_time(&self, time: u64) -> usize {
        let mut best = self.root;
        for node in self.nodes.values() {
            if node.time <= time && node.seq > best {
                best = node.seq;
            }
        }
        best
    }

    pub fn leaves(&self) -> Vec<&HistoryNode<M>> {
        self.nodes
            .values()
            .filter(|node| node.children.is_empty() && node.parent.is_some())
            .collect()
    }

    /// The depth of a state: how many changes undo would revert to reach the original text.
    pub fn branch_depth(&self, mut seq: usize) -> usize {
        let mut depth = 0;
        while let Some(node) = self.nodes.get(&seq) {
            let Some(parent_seq) = node.parent else { break };
            if let Some(parent) = self.nodes.get(&parent_seq)
                && parent.children.len() > 1
                && parent.children.first() != Some(&seq)
            {
                depth += 1;
            }
            seq = parent_seq;
        }
        depth
    }

    pub fn depth(&self, mut seq: usize) -> usize {
        let mut depth = 0;
        while let Some(parent) = self.nodes.get(&seq).and_then(|n| n.parent) {
            depth += 1;
            seq = parent;
        }
        depth
    }

    /// Forgets the oldest states until at most `count` changes remain, as `'undolevels'` does.
    pub fn limit(&mut self, count: usize) {
        while self.nodes.len().saturating_sub(1) > count {
            let Some(oldest) = self.nodes.keys().copied().find(|&seq| seq != self.root) else {
                break;
            };
            let linear_ancestor = self.current != self.root
                && self.nodes[&self.root].children.len() == 1
                && self.nodes[&oldest].parent == Some(self.root);
            if linear_ancestor || self.is_ancestor(oldest, self.current) {
                self.reroot(oldest);
            } else {
                self.drop_node(oldest);
            }
        }
    }

    fn is_ancestor(&self, ancestor: usize, mut node: usize) -> bool {
        loop {
            if node == ancestor {
                return true;
            }
            match self.nodes.get(&node).and_then(|n| n.parent) {
                Some(parent) => node = parent,
                None => return false,
            }
        }
    }

    fn reroot(&mut self, node: usize) {
        let old = self.root;
        let siblings: Vec<usize> = self.nodes[&old].children.clone();
        for sibling in siblings {
            if sibling != node {
                self.drop_node(sibling);
            }
        }
        self.nodes.remove(&old);
        if let Some(n) = self.nodes.get_mut(&node) {
            n.parent = None;
            n.patch.clear();
        }
        self.root = node;
    }

    fn drop_node(&mut self, node: usize) {
        let parent = self.nodes.get(&node).and_then(|n| n.parent);
        if let Some(p_seq) = parent
            && let Some(p) = self.nodes.get_mut(&p_seq)
        {
            p.children.retain(|&c| c != node);
            if p.redo_child == Some(node) {
                p.redo_child = None;
            }
        }
        let mut stack = vec![node];
        while let Some(seq) = stack.pop() {
            if let Some(removed) = self.nodes.remove(&seq) {
                stack.extend(removed.children);
            }
        }
    }

    fn path(&self, from: usize, to: usize) -> Vec<Hop> {
        let mut ancestors = HashSet::new();
        let mut cur = Some(from);
        while let Some(seq) = cur {
            ancestors.insert(seq);
            cur = self.nodes.get(&seq).and_then(|n| n.parent);
        }
        let mut down = Vec::new();
        let mut meet = to;
        while !ancestors.contains(&meet) {
            down.push(meet);
            meet = self.nodes[&meet].parent.expect("tree is connected");
        }
        let mut hops = Vec::new();
        let mut up = from;
        while up != meet {
            let node = &self.nodes[&up];
            hops.push(Hop {
                node_seq: up,
                patch: invert(&node.patch),
                undo: true,
            });
            up = node.parent.expect("tree is connected");
        }
        for seq in down.into_iter().rev() {
            let node = &self.nodes[&seq];
            hops.push(Hop {
                node_seq: seq,
                patch: node.patch.clone(),
                undo: false,
            });
        }
        hops
    }
}
