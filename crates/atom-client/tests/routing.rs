//! The routing through its public API.

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        sync::atomic::{AtomicBool, Ordering},
        thread,
    };

    use atom_client::{Routing, routing::Error};
    use atom_core::{Database, DatabaseId, Range, Route, RouteHash, Schema, Version};

    const OVERRIDDEN: RouteHash = RouteHash(7);
    const OTHER: RouteHash = RouteHash(u64::MAX / 2);

    /// A schema where the route table and the override both point at database
    /// `version % 2`, so any mix of two versions shows as a disagreement.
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
            HashMap::from([(OVERRIDDEN, database)]),
            databases,
        )
        .expect("a single route over a registered database is valid")
    }

    /// Reads snapshots until `done`, checking each is one version and not a mix.
    fn read_until(routing: &Routing, done: &AtomicBool) {
        while !done.load(Ordering::Relaxed) {
            let seen = routing.snapshot();
            let expected = seen.lookup(OVERRIDDEN);
            assert_eq!(
                seen.lookup(OTHER),
                expected,
                "the override and the route table come from one version"
            );
            assert_eq!(
                expected,
                DatabaseId(usize::from(seen.version().0 % 2 == 1)),
                "and that version is the one reported"
            );
        }
    }

    /// Installs versions `offset + 1`, `offset + 5`, and so on.
    fn install_steps(routing: &Routing, offset: u64) {
        for step in 0..2_000 {
            // a refusal is expected: another thread got a newer version in first
            drop(routing.install(schema(step * 4 + offset + 1)));
        }
    }

    #[test]
    fn install_newer_version_replaces_the_schema() {
        let routing = Routing::new(schema(1));
        assert_eq!(routing.install(schema(2)).expect("newer"), Version(2));
        assert_eq!(routing.version(), Version(2));
        assert_eq!(routing.lookup(OTHER), DatabaseId(0));
    }

    #[test]
    fn install_same_or_older_version_is_refused_and_changes_nothing() {
        let routing = Routing::new(schema(5));
        for version in [5, 4] {
            let error = routing.install(schema(version)).expect_err("not newer");
            assert!(
                matches!(error, Error::NotNewer { installed: Version(5), offered } if offered == Version(version)),
                "the refusal names both versions"
            );
            assert_eq!(routing.version(), Version(5));
            assert_eq!(routing.lookup(OTHER), DatabaseId(1));
        }
    }

    #[test]
    fn readers_never_see_a_mix_of_two_versions() {
        let routing = Routing::new(schema(0));
        let done = AtomicBool::new(false);
        thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| read_until(&routing, &done));
            }
            for version in 1..=20_000 {
                routing.install(schema(version)).expect("newer");
            }
            done.store(true, Ordering::Relaxed);
        });
        assert_eq!(routing.version(), Version(20_000));
    }

    #[test]
    fn concurrent_installs_end_on_the_newest_version() {
        let routing = Routing::new(schema(0));
        thread::scope(|scope| {
            for offset in 0..4_u64 {
                let routing = &routing;
                scope.spawn(move || install_steps(routing, offset));
            }
        });
        assert_eq!(routing.version(), Version(8_000));
    }
}
