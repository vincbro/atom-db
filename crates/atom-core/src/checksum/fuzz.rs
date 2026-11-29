//! Random row sets on two sides, checked against a plain comparison of the rows.
//!
//! The model does not use the tree's buckets: every row on one side only, or on both
//! with different data, must lie in some differing bucket the tree reports, and every
//! bucket it reports must hold at least one such row. Equal sides must report none.
//!
//! A second test builds a tree one `insert` at a time, with the invariant check after
//! each call, and compares it with a tree built from the same rows in one go.

use std::collections::HashMap;

use proptest::{collection, prelude::*};

use super::*;
use crate::strategies;

fn rows() -> impl Strategy<Value = Vec<Row>> {
    collection::vec(
        (strategies::route_hash(), 0..6_u64, 0..3_u64).prop_map(|(hash, key, digest)| Row {
            hash,
            key,
            digest,
        }),
        0..40,
    )
}

/// One row per identity, the way a table holds them.
fn by_identity(rows: &[Row]) -> HashMap<(u64, u64), Row> {
    rows.iter()
        .map(|row| ((row.hash.0, row.key), *row))
        .collect()
}

proptest! {
    #[test]
    fn the_tree_finds_exactly_the_differing_rows(
        source in rows(),
        target in rows(),
        depth in 0..7_u8,
        range in strategies::range(),
    ) {
        let (source, target) = (by_identity(&source), by_identity(&target));
        let (source, target): (Vec<_>, Vec<_>) = (source.into_values().collect(), target.into_values().collect());
        let (Ok(one), Ok(other)) = (
            Tree::build(range, depth, source.clone()),
            Tree::build(range, depth, target.clone()),
        ) else {
            prop_assert!(range.first > range.last, "only an empty range is refused");
            return Ok(());
        };
        let found = one.differing(&other).unwrap();
        let diff = diff_rows(&source, &target);
        let inside = |row: &Row| range.contains(row.hash);
        let different: Vec<RouteHash> = diff
            .to_copy
            .iter()
            .chain(&diff.to_delete)
            .filter(|row| inside(row))
            .map(|row| row.hash)
            .collect();

        prop_assert_eq!(found.is_empty(), different.is_empty(), "equal exactly when no row differs");
        for hash in &different {
            prop_assert!(found.iter().any(|bucket| bucket.contains(*hash)), "a differing row lies in a reported bucket");
        }
        for bucket in &found {
            prop_assert!(different.iter().any(|hash| bucket.contains(*hash)), "a reported bucket holds a differing row");
        }
        prop_assert!(found.windows(2).all(|pair| pair[0].last < pair[1].first), "buckets are in order and do not overlap");
        prop_assert_eq!(one.root() == other.root(), found.is_empty(), "the roots agree with the walk");
    }
}

proptest! {
    #[test]
    fn inserting_one_row_at_a_time_equals_building_at_once(
        rows in rows(),
        depth in 0..7_u8,
        range in strategies::range(),
    ) {
        let Ok(mut inserted) = Tree::new(range, depth) else {
            prop_assert!(range.first > range.last, "only an empty range is refused");
            return Ok(());
        };
        for row in &rows {
            prop_assert_eq!(inserted.insert(*row), range.contains(row.hash), "a row is taken exactly when it is in range");
            inserted.check_invariants();
        }
        let built = Tree::build(range, depth, rows).unwrap();
        prop_assert_eq!(inserted.root(), built.root(), "the order of inserts does not matter");
        prop_assert!(inserted.differing(&built).unwrap().is_empty(), "no bucket differs");
    }
}
