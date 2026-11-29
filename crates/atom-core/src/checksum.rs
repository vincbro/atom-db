use std::collections::HashMap;

use crate::{hash::RouteHash, selector::Range};

mod error;
#[cfg(test)]
mod fuzz;
pub use error::{Error, Result};

/// The deepest tree: 2^20 buckets, about 8 MB of sums.
pub const MAX_DEPTH: u8 = 20;

/// A row as the checksum sees it: where it routes, which row it is, and a digest of
/// what it holds. Two rows are the same row when `hash` and `key` agree, and the same
/// data when `digest` agrees too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub hash: RouteHash,
    pub key: u64,
    pub digest: u64,
}

impl Row {
    /// The number a row adds to its bucket: its three parts mixed, so that a changed
    /// digest, a moved key and a swapped pair all change the sum.
    fn fingerprint(self) -> u64 {
        // each part is multiplied in before the next is xored: xoring two parts into one
        // unscrambled value would make (hash, key) pairs with the same xor look alike
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        for part in [self.hash.0, self.key, self.digest] {
            state = (state ^ part).wrapping_mul(0xff51_afd7_ed55_8ccd);
            state ^= state >> 32;
        }
        state
    }
}

/// The checksums of the rows in a hash range, in `2^depth` buckets of equal width.
///
/// A bucket is picked by the **value** of a row's hash, not by its position among
/// the rows, so a row that exists on one side only changes the bucket it belongs to
/// and nothing else. A bucket's sum is the wrapping sum of its rows' fingerprints, so
/// the order rows are added in does not matter, and a node above is the sum of its
/// two children.
///
/// Invariants, which hold after every call and which a debug build checks:
/// - Every node above the buckets is the wrapping sum of its two children.
/// - `nodes` has `2^(depth + 1)` entries: a heap, with the root at 1.
#[derive(Clone, Debug)]
pub struct Tree {
    range: Range,
    depth: u8,
    nodes: Box<[u64]>,
}

impl Tree {
    /// An empty tree over `range` with `2^depth` buckets.
    pub fn new(range: Range, depth: u8) -> Result<Self> {
        if range.first > range.last {
            return Err(Error::EmptyRange);
        }
        if depth > MAX_DEPTH {
            return Err(Error::TooDeep(depth));
        }
        Ok(Self {
            range,
            depth,
            nodes: vec![0; 1_usize << (depth + 1)].into(),
        })
    }

    /// A tree over `range` holding every row of `rows` that lies in it.
    pub fn build(range: Range, depth: u8, rows: impl IntoIterator<Item = Row>) -> Result<Self> {
        let mut tree = Self::new(range, depth)?;
        for row in rows {
            tree.add(row);
        }
        tree.rebuild();
        Ok(tree)
    }

    /// The sum of the whole range. Equal roots mean equal rows.
    #[must_use]
    pub fn root(&self) -> u64 {
        self.nodes[1]
    }

    #[must_use]
    pub fn range(&self) -> Range {
        self.range
    }

    /// Adds a row to its bucket and the sums above it. Returns `false`, changing
    /// nothing, for a row outside the range.
    pub fn insert(&mut self, row: Row) -> bool {
        if !self.add(row) {
            return false;
        }
        self.rebuild();
        true
    }

    /// The ranges of the buckets whose sums differ from `other`'s, in order. The walk
    /// goes down only through nodes that differ, so equal trees cost one comparison.
    pub fn differing(&self, other: &Self) -> Result<Vec<Range>> {
        if self.range != other.range || self.depth != other.depth {
            return Err(Error::Mismatched);
        }
        let mut found = Vec::new();
        self.descend(other, 1, &mut found);
        Ok(found)
    }

    fn descend(&self, other: &Self, node: usize, found: &mut Vec<Range>) {
        if self.nodes[node] == other.nodes[node] {
            return;
        }
        let first_leaf = 1_usize << self.depth;
        if node >= first_leaf {
            found.push(self.bucket(node - first_leaf));
            return;
        }
        self.descend(other, 2 * node, found);
        self.descend(other, 2 * node + 1, found);
    }

    fn size(&self) -> u128 {
        u128::from(self.range.last.0 - self.range.first.0) + 1
    }

    /// The bucket a hash in the range falls in.
    fn index(&self, hash: RouteHash) -> usize {
        let offset = u128::from(hash.0 - self.range.first.0);
        let index = (offset << self.depth) / self.size();
        usize::try_from(index).expect("a bucket index is below 2^20")
    }

    /// The hashes bucket `index` holds: from the first one that falls in it to the last one before the next.
    fn bucket(&self, index: usize) -> Range {
        let start = |bucket: u128| {
            let offset = (bucket * self.size()).div_ceil(1 << self.depth);
            u64::try_from(offset).expect("an offset inside the range fits in 64 bits")
        };
        let first = self.range.first.0 + start(index as u128);
        let last = if index + 1 == 1 << self.depth {
            self.range.last.0
        } else {
            self.range.first.0 + start(index as u128 + 1) - 1
        };
        Range {
            first: RouteHash(first),
            last: RouteHash(last),
        }
    }

    /// Puts a row's fingerprint in its bucket, without updating the sums above.
    fn add(&mut self, row: Row) -> bool {
        if !self.range.contains(row.hash) {
            return false;
        }
        let leaf = (1_usize << self.depth) + self.index(row.hash);
        self.nodes[leaf] = self.nodes[leaf].wrapping_add(row.fingerprint());
        true
    }

    /// Recomputes every sum above the buckets.
    fn rebuild(&mut self) {
        for node in (1..1_usize << self.depth).rev() {
            self.nodes[node] = self.nodes[2 * node].wrapping_add(self.nodes[2 * node + 1]);
        }
        self.check_invariants();
    }

    /// Does nothing in a release build.
    fn check_invariants(&self) {
        if !cfg!(debug_assertions) {
            return;
        }
        assert_eq!(
            self.nodes.len(),
            1 << (self.depth + 1),
            "a tree of depth d is a heap of 2^(d+1) entries"
        );
        for node in 1..1_usize << self.depth {
            assert_eq!(
                self.nodes[node],
                self.nodes[2 * node].wrapping_add(self.nodes[2 * node + 1]),
                "a node is the sum of its children"
            );
        }
    }
}

/// How the rows of two sides of a range differ, found by comparing them by identity.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RowDiff {
    /// Rows the source has that the target lacks or holds with other data.
    pub to_copy: Box<[Row]>,
    /// Rows only the target has: they were deleted on the source.
    pub to_delete: Box<[Row]>,
}

impl RowDiff {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.to_copy.is_empty() && self.to_delete.is_empty()
    }
}

/// Lists how `source` differs from `target`. A row is the same row when its hash and key agree.
#[must_use]
pub fn diff_rows(source: &[Row], target: &[Row]) -> RowDiff {
    let held: HashMap<(u64, u64), u64> = target
        .iter()
        .map(|row| ((row.hash.0, row.key), row.digest))
        .collect();
    let wanted: HashMap<(u64, u64), u64> = source
        .iter()
        .map(|row| ((row.hash.0, row.key), row.digest))
        .collect();
    RowDiff {
        to_copy: source
            .iter()
            .filter(|row| held.get(&(row.hash.0, row.key)) != Some(&row.digest))
            .copied()
            .collect(),
        to_delete: target
            .iter()
            .filter(|row| !wanted.contains_key(&(row.hash.0, row.key)))
            .copied()
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHOLE: Range = Range {
        first: RouteHash(0),
        last: RouteHash(u64::MAX),
    };

    fn row(hash: u64, key: u64, digest: u64) -> Row {
        Row {
            hash: RouteHash(hash),
            key,
            digest,
        }
    }

    #[test]
    fn equal_rows_in_any_order_give_equal_roots() {
        let one = Tree::build(WHOLE, 4, [row(1, 1, 7), row(u64::MAX, 2, 8)]).unwrap();
        let other = Tree::build(WHOLE, 4, [row(u64::MAX, 2, 8), row(1, 1, 7)]).unwrap();
        assert_eq!(one.root(), other.root(), "order does not matter");
        assert!(one.differing(&other).unwrap().is_empty(), "nothing differs");
    }

    #[test]
    fn a_row_on_one_side_names_its_bucket_only() {
        let source = Tree::build(WHOLE, 4, [row(1 << 60, 1, 7), row(5 << 60, 2, 8)]).unwrap();
        let target = Tree::build(WHOLE, 4, [row(1 << 60, 1, 7)]).unwrap();
        let found = source.differing(&target).unwrap();
        assert_eq!(
            found,
            [Range {
                first: RouteHash(5 << 60),
                last: RouteHash((6 << 60) - 1),
            }],
            "the fifth of 16 buckets, and no other"
        );
    }

    #[test]
    fn changed_data_differs_though_the_row_exists_on_both_sides() {
        let source = Tree::build(WHOLE, 2, [row(10, 1, 7)]).unwrap();
        let target = Tree::build(WHOLE, 2, [row(10, 1, 8)]).unwrap();
        assert_eq!(
            source.differing(&target).unwrap().len(),
            1,
            "same key, other digest"
        );
    }

    #[test]
    fn a_row_outside_the_range_is_refused() {
        let range = Range {
            first: RouteHash(100),
            last: RouteHash(200),
        };
        let mut tree = Tree::new(range, 2).unwrap();
        assert!(!tree.insert(row(99, 1, 1)), "below");
        assert!(!tree.insert(row(201, 1, 1)), "above");
        assert_eq!(tree.root(), 0, "nothing was added");
        assert!(tree.insert(row(200, 1, 1)), "the last hash is inside");
    }

    #[test]
    fn bad_shapes_are_errors() {
        let empty = Range {
            first: RouteHash(5),
            last: RouteHash(4),
        };
        assert!(
            matches!(Tree::new(empty, 1), Err(Error::EmptyRange)),
            "empty"
        );
        assert!(
            matches!(Tree::new(WHOLE, 21), Err(Error::TooDeep(21))),
            "too deep"
        );
        let one = Tree::new(WHOLE, 1).unwrap();
        let other = Tree::new(WHOLE, 2).unwrap();
        assert!(
            matches!(one.differing(&other), Err(Error::Mismatched)),
            "depths differ"
        );
    }

    #[test]
    fn rows_whose_hash_and_key_xor_alike_are_still_different() {
        // found by the fuzz test: (hash, key) pairs with the same xor fingerprinted alike
        let source = Tree::build(WHOLE, 0, [row(0x1000_0000_0000_0001, 5, 1)]).unwrap();
        let target = Tree::build(WHOLE, 0, [row(0x1000_0000_0000_0000, 4, 1)]).unwrap();
        assert_eq!(
            source.differing(&target).unwrap().len(),
            1,
            "two different rows"
        );
    }

    #[test]
    fn rows_are_diffed_by_identity() {
        let source = [row(1, 1, 7), row(2, 2, 8), row(3, 3, 9)];
        let target = [row(1, 1, 7), row(2, 2, 0), row(4, 4, 1)];
        let diff = diff_rows(&source, &target);
        assert_eq!(
            *diff.to_copy,
            [row(2, 2, 8), row(3, 3, 9)],
            "changed and missing"
        );
        assert_eq!(*diff.to_delete, [row(4, 4, 1)], "only on the target");
    }
}
