/// A non-empty list with a focus. Zippers are a comonad: `extract` reads the focus,
/// and `extend` runs a function at every focus position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Zipper<T> {
    pub before: Vec<T>,
    pub focus: T,
    pub after: Vec<T>,
}

impl<T: Clone> Zipper<T> {
    pub fn from_list(items: &[T], index: usize) -> Option<Self> {
        if items.is_empty() {
            return None;
        }
        let i = index.min(items.len() - 1);
        Some(Self {
            before: items[..i].to_vec(),
            focus: items[i].clone(),
            after: items[i + 1..].to_vec(),
        })
    }

    pub fn to_list(&self) -> Vec<T> {
        let mut out = Vec::with_capacity(self.size());
        out.extend(self.before.iter().cloned());
        out.push(self.focus.clone());
        out.extend(self.after.iter().cloned());
        out
    }

    pub fn position(&self) -> usize {
        self.before.len()
    }

    pub fn size(&self) -> usize {
        self.before.len() + 1 + self.after.len()
    }

    pub fn extract(&self) -> &T {
        &self.focus
    }

    /// Moves the focus by `delta`, or returns `None` when that runs off either end.
    pub fn move_by(&self, delta: isize) -> Option<Self> {
        let target = self.position() as isize + delta;
        if target < 0 || (target as usize) >= self.size() {
            return None;
        }
        Self::from_list(&self.to_list(), target as usize)
    }

    #[must_use]
    pub fn move_to(&self, index: usize) -> Self {
        Self::from_list(&self.to_list(), index).expect("zipper is non-empty")
    }

    pub fn map<U>(&self, mut f: impl FnMut(&T) -> U) -> Zipper<U> {
        Zipper {
            before: self.before.iter().map(&mut f).collect(),
            focus: f(&self.focus),
            after: self.after.iter().map(&mut f).collect(),
        }
    }

    /// Every refocusing of the zipper, focused on itself.
    pub fn duplicate(&self) -> Zipper<Self> {
        let items = self.to_list();
        let all: Vec<Self> = (0..items.len())
            .map(|i| Self::from_list(&items, i).expect("zipper is non-empty"))
            .collect();
        Zipper::from_list(&all, self.position()).expect("zipper is non-empty")
    }

    pub fn extend<U>(&self, mut f: impl FnMut(&Self) -> U) -> Zipper<U> {
        self.duplicate().map(|z| f(z))
    }
}
