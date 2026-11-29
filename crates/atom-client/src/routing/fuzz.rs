//! Random install sequences, checked against a model that keeps the highest version.
//!
//! An install is accepted only above everything accepted before, so the model is
//! one number. After every call the routing has to agree with it, and a lookup has
//! to answer from the schema of exactly that version.

use std::collections::HashMap;

use atom_core::{Database, DatabaseId, Range, Route};
use proptest::{collection, prelude::*};

use super::*;

const PROBE: RouteHash = RouteHash(7);

/// A schema whose route table and override both point at database `version % 2`.
fn schema(version: u64) -> Schema {
    let database = DatabaseId(usize::from(version % 2 == 1));
    let databases = (0..2)
        .map(|index| {
            Some(Database {
                name: format!("db{index}").into(),
                url: "postgres://".into(),
            })
        })
        .collect();
    let routes = Box::new([Route {
        range: Range {
            first: RouteHash(0),
            last: RouteHash(u64::MAX),
        },
        database,
    }]);
    Schema::new(
        Version(version),
        4,
        routes,
        HashMap::from([(PROBE, database)]),
        databases,
    )
    .expect("a single route over a registered database is valid")
}

/// Mostly small versions, so repeats and older ones come up, and sometimes the ends.
fn version() -> impl Strategy<Value = u64> {
    prop_oneof![
        8 => 0_u64..6,
        1 => Just(u64::MAX),
        1 => Just(u64::MAX - 1),
    ]
}

proptest! {
    #[test]
    fn install_keeps_the_highest_version(
        first in version(),
        versions in collection::vec(version(), 0..40),
    ) {
        let routing = Routing::new(schema(first));
        let mut highest = first;
        for offered in versions {
            let result = routing.install(schema(offered));
            prop_assert_eq!(result.is_ok(), offered > highest, "only a higher version is accepted");
            highest = highest.max(offered);
            prop_assert_eq!(routing.version(), Version(highest), "the version is the highest accepted");
            let seen = routing.snapshot();
            prop_assert_eq!(seen.lookup(PROBE), seen.lookup(RouteHash(u64::MAX)), "one whole schema");
            prop_assert_eq!(routing.lookup(PROBE), schema(highest).lookup(PROBE), "the schema of that version");
        }
    }
}
