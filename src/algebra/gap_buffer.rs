/// A sequence of integers with a gap at the place last changed, so that inserting or removing values there costs as
/// much as the values inserted and the distance the gap moves, not the length of the sequence.
#[derive(Debug, Clone, Default)]
pub struct GapBuffer {
    data: Vec<i32>,
    gap_start: usize,
    gap_end: usize,
}

impl GapBuffer {
    pub fn new(values: &[i32]) -> Self {
        Self {
            data: values.to_vec(),
            gap_start: values.len(),
            gap_end: values.len(),
        }
    }

    pub fn len(&self) -> usize {
        self.data.len() - (self.gap_end - self.gap_start)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn slot(&self, index: usize) -> Option<usize> {
        (index < self.len()).then(|| {
            if index < self.gap_start {
                index
            } else {
                index + self.gap_end - self.gap_start
            }
        })
    }

    /// The value at `index`, if there is one.
    pub fn get(&self, index: usize) -> Option<i32> {
        self.slot(index).map(|slot| self.data[slot])
    }

    /// Sets the value at `index`, and says whether there was one.
    pub fn set(&mut self, index: usize, value: i32) -> bool {
        self.slot(index).is_some_and(|slot| {
            self.data[slot] = value;
            true
        })
    }

    /// Replaces `removed` values from `at` with `inserted` values, which hold zero until set. Both are cut to fit
    /// the values there are.
    pub fn splice(&mut self, at: usize, removed: usize, inserted: usize) {
        let at = at.min(self.len());
        let removed = removed.min(self.len() - at);
        self.move_gap(at);
        self.gap_end += removed;
        if self.gap_end - self.gap_start < inserted {
            self.grow(inserted);
        }
        self.data[self.gap_start..self.gap_start + inserted].fill(0);
        self.gap_start += inserted;
    }

    pub fn to_vec(&self) -> Vec<i32> {
        let mut values = Vec::with_capacity(self.len());
        values.extend_from_slice(&self.data[..self.gap_start]);
        values.extend_from_slice(&self.data[self.gap_end..]);
        values
    }

    fn move_gap(&mut self, to: usize) {
        let gap = self.gap_end - self.gap_start;
        if to < self.gap_start {
            self.data.copy_within(to..self.gap_start, to + gap);
        } else if to > self.gap_start {
            self.data
                .copy_within(self.gap_end..to + gap, self.gap_start);
        }
        self.gap_start = to;
        self.gap_end = to + gap;
    }

    fn grow(&mut self, needed: usize) {
        let tail = self.data.len() - self.gap_end;
        let capacity = (self.data.len() * 2).max(self.len() + needed).max(16);
        let mut data = vec![0; capacity];
        data[..self.gap_start].copy_from_slice(&self.data[..self.gap_start]);
        data[capacity - tail..].copy_from_slice(&self.data[self.gap_end..]);
        self.data = data;
        self.gap_end = capacity - tail;
    }
}
