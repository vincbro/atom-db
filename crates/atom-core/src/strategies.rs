//! Inputs for the fuzz tests that sit where the hash space breaks.

use proptest::prelude::*;

use crate::{
    hash::RouteHash,
    selector::{Range, Selector},
};

/// Mostly a hash at or next to the edge of a cell of a 16-cell grid, since
/// that is where ranges, routes and locks break. The rest are anywhere.
pub(crate) fn route_hash() -> impl Strategy<Value = RouteHash> {
    let edge = (0_u64..16, 0_u64..3)
        .prop_map(|(cell, nudge)| (cell << 60).wrapping_add(nudge).wrapping_sub(1));
    prop_oneof![
        1 => any::<u64>(),
        4 => edge,
    ]
    .prop_map(RouteHash)
}

/// A range that is usually in order, and sometimes reversed, which is invalid input.
pub(crate) fn range() -> impl Strategy<Value = Range> {
    let ordered = (route_hash(), route_hash()).prop_map(|(one, other)| Range {
        first: one.min(other),
        last: one.max(other),
    });
    let unordered = (route_hash(), route_hash()).prop_map(|(first, last)| Range { first, last });
    prop_oneof![
        4 => ordered,
        1 => unordered,
    ]
}

/// A single customer or a range, which may be reversed.
pub(crate) fn selector() -> impl Strategy<Value = Selector> {
    prop_oneof![
        1 => route_hash().prop_map(Selector::Customer),
        3 => range().prop_map(Selector::Range),
    ]
}
