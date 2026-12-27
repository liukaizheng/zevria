//! Persistent sequence of commits. A forest of perfect binary trees (binary
//! counter) makes sealing a commit amortized O(1), with O(log n) shared roots
//! in a snapshot. The only mutable part is the owner's directory. A partial
//! last commit is a view; no payload is copied even on an edit inside a batch.
use super::TranscriptItem;
use std::{
    ops::{Bound, Index, RangeBounds},
    sync::Arc,
};

#[derive(Debug, Clone, Default)]
pub(super) struct History {
    roots: Vec<Tree>,
    len: usize,
}
#[derive(Debug, Clone)]
struct Tree {
    len: usize,
    height: u32,
    node: Arc<Node>,
}
#[derive(Debug)]
enum Node {
    Commit(
        Vec<TranscriptItem>,
        Option<(Arc<std::path::PathBuf>, usize)>,
    ),
    Branch(Tree, Tree),
}

impl Tree {
    fn block(&self, mut index: usize) -> (&[TranscriptItem], usize, Option<SourceLocation<'_>>) {
        let mut tree = self;
        loop {
            match tree.node.as_ref() {
                Node::Commit(items, source) => {
                    return (
                        &items[..tree.len],
                        index,
                        source.as_ref().map(|(path, line)| SourceLocation {
                            path,
                            line: *line,
                            event: index + 1,
                        }),
                    );
                }
                Node::Branch(left, right) => {
                    tree = if index < left.len {
                        left
                    } else {
                        index -= left.len;
                        right
                    };
                }
            }
        }
    }
}

impl History {
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn view(&self) -> Items<'_> {
        Items {
            source: Source::Shared(self),
            start: 0,
            end: self.len,
        }
    }
    pub fn iter(&self) -> Iter<'_> {
        self.view().iter()
    }
    pub fn push(&mut self, item: TranscriptItem) {
        self.commit(vec![item]);
    }
    pub fn commit(&mut self, items: Vec<TranscriptItem>) {
        self.seal(items, None);
    }
    pub fn seal(
        &mut self,
        items: Vec<TranscriptItem>,
        source: Option<(Arc<std::path::PathBuf>, usize)>,
    ) {
        if !items.is_empty() {
            self.attach(Tree {
                len: items.len(),
                height: 0,
                node: Arc::new(Node::Commit(items, source)),
            });
        }
    }
    fn attach(&mut self, mut tree: Tree) {
        self.len += tree.len;
        while self
            .roots
            .last()
            .is_some_and(|last| last.height == tree.height)
        {
            let left = self.roots.pop().unwrap();
            tree = Tree {
                len: left.len + tree.len,
                height: tree.height + 1,
                node: Arc::new(Node::Branch(left, tree)),
            };
        }
        self.roots.push(tree);
    }
    pub fn prefix(&self, mut len: usize) -> Self {
        assert!(len <= self.len);
        let mut result = Self::default();
        for root in &self.roots {
            let mut tree = root;
            while len > 0 && len < tree.len {
                match tree.node.as_ref() {
                    Node::Commit(..) => {
                        result.attach(Tree {
                            len,
                            ..tree.clone()
                        });
                        return result;
                    }
                    Node::Branch(left, right) => {
                        if len < left.len {
                            tree = left;
                        } else {
                            result.attach(left.clone());
                            len -= left.len;
                            tree = right;
                        }
                    }
                }
            }
            if len == 0 {
                break;
            }
            result.attach(tree.clone());
            len -= tree.len;
        }
        result
    }
    pub fn append_shared(&mut self, history: &Self) {
        for tree in &history.roots {
            self.attach(tree.clone());
        }
    }
    pub fn truncate(&mut self, len: usize) {
        *self = self.prefix(len);
    }
    pub fn into_vec(self) -> Vec<TranscriptItem> {
        fn collect(tree: Tree, out: &mut Vec<TranscriptItem>) {
            match Arc::try_unwrap(tree.node) {
                Ok(Node::Branch(left, right)) => {
                    collect(left, out);
                    collect(right, out);
                }
                Ok(Node::Commit(items, _)) => out.extend(items.into_iter().take(tree.len)),
                Err(node) => {
                    let history = History {
                        len: tree.len,
                        roots: vec![Tree { node, ..tree }],
                    };
                    out.extend(history.iter().cloned());
                }
            }
        }
        let mut out = Vec::with_capacity(self.len);
        for root in self.roots {
            collect(root, &mut out);
        }
        out
    }
}
impl From<Vec<TranscriptItem>> for History {
    fn from(items: Vec<TranscriptItem>) -> Self {
        let mut history = Self::default();
        history.commit(items);
        history
    }
}

#[derive(Clone, Copy)]
enum Source<'a> {
    Slice(&'a [TranscriptItem]),
    Shared(&'a History),
}

/// Original one-based physical source for a loaded fact. Not a persistent ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceLocation<'a> {
    pub path: &'a std::path::Path,
    pub line: usize,
    pub event: usize,
}

/// Repeatable, borrowed range. Consumers need not know the block layout.
#[derive(Clone, Copy)]
pub struct Items<'a> {
    source: Source<'a>,
    start: usize,
    end: usize,
}
impl<'a> Items<'a> {
    pub fn len(self) -> usize {
        self.end - self.start
    }
    pub fn is_empty(self) -> bool {
        self.start == self.end
    }
    pub fn range(self, bounds: impl RangeBounds<usize>) -> Self {
        let start = match bounds.start_bound() {
            Bound::Included(&i) => i,
            Bound::Excluded(&i) => i + 1,
            Bound::Unbounded => 0,
        };
        let end = match bounds.end_bound() {
            Bound::Included(&i) => i + 1,
            Bound::Excluded(&i) => i,
            Bound::Unbounded => self.len(),
        };
        assert!(start <= end && end <= self.len());
        Self {
            start: self.start + start,
            end: self.start + end,
            ..self
        }
    }
    pub fn source_location(self, index: usize) -> Option<SourceLocation<'a>> {
        (index < self.len())
            .then(|| self.locate(self.start + index).2)
            .flatten()
    }
    pub(super) fn safe_cut(self, index: usize) -> bool {
        if index == 0 || index == self.len() {
            return true;
        }
        let (commit, offset) = self.block(self.start + index);
        if offset == 0 {
            return true;
        }
        // Cursor safety alone does not protect a result with its Plan/skill
        // evidence, an ensemble seal, or a typed contract and its owner.
        !matches!(
            commit[offset],
            TranscriptItem::Plan(_)
                | TranscriptItem::Ensemble(_)
                | TranscriptItem::Directive(_)
                | TranscriptItem::RequestDirective(_)
                | TranscriptItem::ToolResults(_)
        ) && !matches!(
            commit[offset - 1],
            TranscriptItem::SkillInvocation(_) | TranscriptItem::ToolResults(_)
        )
    }
    fn block(self, index: usize) -> (&'a [TranscriptItem], usize) {
        let (block, offset, _) = self.locate(index);
        (block, offset)
    }
    fn locate(self, mut index: usize) -> (&'a [TranscriptItem], usize, Option<SourceLocation<'a>>) {
        match self.source {
            Source::Slice(slice) => (slice, index, None),
            Source::Shared(history) => {
                for tree in &history.roots {
                    if index < tree.len {
                        return tree.block(index);
                    }
                    index -= tree.len;
                }
                unreachable!()
            }
        }
    }
    pub fn get(self, index: usize) -> Option<&'a TranscriptItem> {
        if index >= self.len() {
            return None;
        }
        let (items, offset) = self.block(self.start + index);
        Some(&items[offset])
    }
    pub fn first(self) -> Option<&'a TranscriptItem> {
        self.get(0)
    }
    pub fn last(self) -> Option<&'a TranscriptItem> {
        self.get(self.len().checked_sub(1)?)
    }
    pub fn iter(self) -> Iter<'a> {
        Iter {
            items: self,
            front: &[],
            back: &[],
        }
    }
    pub fn starts_with(self, prefix: &[TranscriptItem]) -> bool {
        self.iter().take(prefix.len()).eq(prefix)
    }
    pub fn ends_with(self, suffix: &[TranscriptItem]) -> bool {
        self.iter().rev().take(suffix.len()).eq(suffix.iter().rev())
    }
    pub fn to_vec(self) -> Vec<TranscriptItem> {
        self.iter().cloned().collect()
    }
    pub(super) fn commits(mut self) -> impl Iterator<Item = &'a [TranscriptItem]> {
        std::iter::from_fn(move || {
            if self.is_empty() {
                return None;
            }
            let (block, offset) = self.block(self.start);
            let len = (block.len() - offset).min(self.len());
            self.start += len;
            Some(&block[offset..offset + len])
        })
    }
}
impl<'a> From<&'a History> for Items<'a> {
    fn from(s: &'a History) -> Self {
        s.view()
    }
}
impl<'a> From<&'a [TranscriptItem]> for Items<'a> {
    fn from(s: &'a [TranscriptItem]) -> Self {
        Self {
            source: Source::Slice(s),
            start: 0,
            end: s.len(),
        }
    }
}
impl<'a> From<&'a Vec<TranscriptItem>> for Items<'a> {
    fn from(s: &'a Vec<TranscriptItem>) -> Self {
        s.as_slice().into()
    }
}
impl<'a, const N: usize> From<&'a [TranscriptItem; N]> for Items<'a> {
    fn from(s: &'a [TranscriptItem; N]) -> Self {
        s.as_slice().into()
    }
}
impl Index<usize> for Items<'_> {
    type Output = TranscriptItem;
    fn index(&self, i: usize) -> &Self::Output {
        self.get(i).expect("transcript index")
    }
}
impl std::fmt::Debug for Items<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}
impl PartialEq for Items<'_> {
    fn eq(&self, r: &Self) -> bool {
        self.iter().eq(r.iter())
    }
}
impl PartialEq<Vec<TranscriptItem>> for Items<'_> {
    fn eq(&self, r: &Vec<TranscriptItem>) -> bool {
        self.iter().eq(r)
    }
}
impl PartialEq<Items<'_>> for Vec<TranscriptItem> {
    fn eq(&self, r: &Items<'_>) -> bool {
        r == self
    }
}
impl<'a> IntoIterator for Items<'a> {
    type Item = &'a TranscriptItem;
    type IntoIter = Iter<'a>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}
#[derive(Clone)]
pub struct Iter<'a> {
    items: Items<'a>,
    front: &'a [TranscriptItem],
    back: &'a [TranscriptItem],
}
impl<'a> Iterator for Iter<'a> {
    type Item = &'a TranscriptItem;
    fn next(&mut self) -> Option<Self::Item> {
        if self.items.is_empty() {
            return None;
        }
        if self.front.is_empty() {
            let (block, offset) = self.items.block(self.items.start);
            self.front = &block[offset..];
        }
        self.items.start += 1;
        let (item, rest) = self.front.split_first()?;
        self.front = rest;
        Some(item)
    }
    fn nth(&mut self, n: usize) -> Option<Self::Item> {
        self.items.start += n.min(self.items.len());
        self.front = &[];
        self.next()
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.items.len(), Some(self.items.len()))
    }
}
impl DoubleEndedIterator for Iter<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.items.is_empty() {
            return None;
        }
        self.items.end -= 1;
        if self.back.is_empty() {
            let (block, offset) = self.items.block(self.items.end);
            self.back = &block[..=offset];
        }
        let (item, rest) = self.back.split_last()?;
        self.back = rest;
        Some(item)
    }
}
impl ExactSizeIterator for Iter<'_> {}

impl<const N: usize> PartialEq<&[TranscriptItem; N]> for Items<'_> {
    fn eq(&self, r: &&[TranscriptItem; N]) -> bool {
        self.iter().eq(r.iter())
    }
}
impl PartialEq<&[TranscriptItem]> for Items<'_> {
    fn eq(&self, r: &&[TranscriptItem]) -> bool {
        self.iter().eq(r.iter())
    }
}
impl PartialEq<&Vec<TranscriptItem>> for Items<'_> {
    fn eq(&self, r: &&Vec<TranscriptItem>) -> bool {
        self.iter().eq(r.iter())
    }
}
