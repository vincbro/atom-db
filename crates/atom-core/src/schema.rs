use std::{collections::HashMap, iter};

use crate::{
    database::{Database, DatabaseId},
    hash::RouteHash,
    selector::Range,
    version::Version,
};

mod error;
#[cfg(test)]
mod fuzz;
pub use error::{Error, Result};

/// The most bits a lock grid can use: 65 536 cells.
pub const MAX_LOCK_BITS: u8 = 16;

/// A stretch of the hash space and the database that holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Route {
    pub range: Range,
    pub database: DatabaseId,
}

impl Route {
    /// The part of this route below `range`, if there is one.
    fn before(self, range: Range) -> Option<Self> {
        (self.range.first < range.first).then(|| Self {
            range: Range {
                first: self.range.first,
                // range.first is above self.range.first, so it is not 0
                last: self.range.last.min(RouteHash(range.first.0 - 1)),
            },
            database: self.database,
        })
    }

    /// The part of this route above `range`, if there is one.
    fn after(self, range: Range) -> Option<Self> {
        (self.range.last > range.last).then(|| Self {
            range: Range {
                // range.last is below self.range.last, so it is not u64::MAX
                first: self.range.first.max(RouteHash(range.last.0 + 1)),
                last: self.range.last,
            },
            database: self.database,
        })
    }
}

/// Joins neighbouring routes that point at the same database.
fn merged(routes: Vec<Route>) -> Box<[Route]> {
    let mut merged: Vec<Route> = Vec::with_capacity(routes.len());
    for route in routes {
        match merged.last_mut() {
            Some(last) if last.database == route.database => last.range.last = route.range.last,
            _ => merged.push(route),
        }
    }
    merged.into()
}

/// Where every customer lives, as one immutable, versioned value.
///
/// A change builds a new schema and swaps it in, so a reader always sees one
/// consistent version. The routes are sorted, cover the whole hash space with no
/// gap or overlap, never repeat a database in two neighbours, and point at
/// registered databases. So a lookup always finds exactly one database.
///
/// The lock grid is part of the schema, so the router and every client cut the
/// hash space into the same `2^lock_bits` cells. The locks themselves are not,
/// since a lock changes without a new version.
#[derive(Clone, Debug)]
pub struct Schema {
    version: Version,
    lock_bits: u8,
    routes: Box<[Route]>,
    overrides: HashMap<RouteHash, DatabaseId>,
    /// The index is the [`DatabaseId`]. `None` is a removed database, since ids are never reused.
    databases: Box<[Option<Database>]>,
}

impl Schema {
    /// Builds a schema from untrusted parts, such as a decoded message or the
    /// store, refusing anything that breaks the rules above.
    pub fn new(
        version: Version,
        lock_bits: u8,
        routes: Box<[Route]>,
        overrides: HashMap<RouteHash, DatabaseId>,
        databases: Box<[Option<Database>]>,
    ) -> Result<Self> {
        let schema = Self {
            version,
            lock_bits,
            routes,
            overrides,
            databases,
        };
        schema.validate()?;
        Ok(schema)
    }

    /// The database a customer with this hash lives on: its override if it
    /// has one, otherwise the database of the route that holds the hash.
    #[must_use]
    pub fn lookup(&self, hash: RouteHash) -> DatabaseId {
        if let Some(&database) = self.overrides.get(&hash) {
            return database;
        }
        // the first route that ends at or above the hash holds it, because the
        // routes cover the whole hash space and the last one ends at the top
        let index = self.routes.partition_point(|route| route.range.last < hash);
        self.routes[index].database
    }

    #[must_use]
    pub fn version(&self) -> Version {
        self.version
    }

    /// How many top bits of a hash pick its lock cell, from 1 to [`MAX_LOCK_BITS`].
    #[must_use]
    pub fn lock_bits(&self) -> u8 {
        self.lock_bits
    }

    #[must_use]
    pub fn routes(&self) -> &[Route] {
        &self.routes
    }

    #[must_use]
    pub fn overrides(&self) -> &HashMap<RouteHash, DatabaseId> {
        &self.overrides
    }

    #[must_use]
    pub fn databases(&self) -> &[Option<Database>] {
        &self.databases
    }

    /// The database with this id, or `None` if it was never registered or was
    /// removed.
    #[must_use]
    pub fn database(&self, id: DatabaseId) -> Option<&Database> {
        self.databases.get(id.0).and_then(Option::as_ref)
    }

    /// A new schema where every hash in `range` lives on `database`.
    ///
    /// Runs that overlap the range are cut at its edges, and equal neighbours
    /// are joined again. A split is an assignment of the upper half of a route to
    /// another database, a move is an assignment of a whole range.
    pub fn assign(&self, range: Range, database: DatabaseId, version: Version) -> Result<Self> {
        if range.first > range.last {
            return Err(Error::EmptyRange);
        }
        self.check_registered(database)?;

        let mut routes = Vec::with_capacity(self.routes.len() + 2);
        let mut placed = false;
        for route in self.routes.iter().copied() {
            routes.extend(route.before(range));
            if !placed && route.range.last >= range.first {
                routes.push(Route { range, database });
                placed = true;
            }
            routes.extend(route.after(range));
        }

        let mut next = Self {
            version,
            ..self.clone()
        };
        next.routes = merged(routes);
        Ok(next.with_invariants_checked())
    }

    /// A new schema with a finer or coarser lock grid. A client has to rebuild
    /// its lock state for it, so the router only sends it while no lock is held.
    pub fn set_lock_bits(&self, lock_bits: u8, version: Version) -> Result<Self> {
        let next = Self {
            version,
            lock_bits,
            ..self.clone()
        };
        next.validate()?;
        Ok(next.with_invariants_checked())
    }

    /// A new schema that sends one customer to `database`, whatever route holds
    /// its hash.
    pub fn set_override(
        &self,
        hash: RouteHash,
        database: DatabaseId,
        version: Version,
    ) -> Result<Self> {
        self.check_registered(database)?;
        let mut next = Self {
            version,
            ..self.clone()
        };
        next.overrides.insert(hash, database);
        Ok(next.with_invariants_checked())
    }

    /// A new schema without the override of this customer. A customer that has
    /// none is not an error.
    #[must_use]
    pub fn clear_override(&self, hash: RouteHash, version: Version) -> Self {
        let mut next = Self {
            version,
            ..self.clone()
        };
        next.overrides.remove(&hash);
        next.with_invariants_checked()
    }

    /// A new schema with one more database, and the id it was given.
    #[must_use]
    pub fn add_database(&self, database: Database, version: Version) -> (Self, DatabaseId) {
        let id = DatabaseId(self.databases.len());
        let mut next = Self {
            version,
            ..self.clone()
        };
        next.databases = self
            .databases
            .iter()
            .cloned()
            .chain(iter::once(Some(database)))
            .collect();
        (next.with_invariants_checked(), id)
    }

    /// A new schema with the database removed. Its id stays taken, so no later
    /// database gets it. Fails while a route or an override still points at it.
    pub fn remove_database(&self, id: DatabaseId, version: Version) -> Result<Self> {
        self.check_registered(id)?;
        if self.routes.iter().any(|route| route.database == id)
            || self.overrides.values().any(|&used| used == id)
        {
            return Err(Error::DatabaseInUse(id));
        }
        let mut next = Self {
            version,
            ..self.clone()
        };
        next.databases[id.0] = None;
        Ok(next.with_invariants_checked())
    }

    fn check_registered(&self, id: DatabaseId) -> Result<()> {
        match self.database(id) {
            Some(_) => Ok(()),
            None => Err(Error::UnknownDatabase(id)),
        }
    }

    fn check_route(&self, index: usize, route: &Route, previous: Option<&Route>) -> Result<()> {
        if route.range.first > route.range.last {
            return Err(Error::EmptyRoute(index));
        }
        // None once the previous route ended at the top, which leaves no room for another
        let expected_first = previous.map_or(Some(0), |before| before.range.last.0.checked_add(1));
        if Some(route.range.first.0) != expected_first {
            return Err(Error::NotContiguous(index));
        }
        if previous.is_some_and(|before| before.database == route.database) {
            return Err(Error::UnmergedRoute(index));
        }
        self.check_registered(route.database)
    }

    /// Checks every rule of the type. This is what `new` applies to untrusted parts.
    fn validate(&self) -> Result<()> {
        if !(1..=MAX_LOCK_BITS).contains(&self.lock_bits) {
            return Err(Error::InvalidLockBits(self.lock_bits));
        }
        let mut previous = None;
        for (index, route) in self.routes.iter().enumerate() {
            self.check_route(index, route, previous)?;
            previous = Some(route);
        }
        if self
            .routes
            .last()
            .is_none_or(|last| last.range.last.0 != u64::MAX)
        {
            return Err(Error::IncompleteCoverage);
        }
        self.overrides
            .values()
            .try_for_each(|&database| self.check_registered(database))
    }

    /// Checks the rules every operation has to leave the schema in. Debug builds only.
    fn check_invariants(&self) {
        if cfg!(debug_assertions) {
            self.validate().expect(
                "every operation keeps the routes contiguous, merged and pointing at registered databases",
            );
        }
    }

    fn with_invariants_checked(self) -> Self {
        self.check_invariants();
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIDDLE: u64 = 0x8000_0000_0000_0000;

    fn database(name: &str) -> Database {
        Database {
            name: name.into(),
            url: format!("postgres://{name}").into(),
        }
    }

    fn databases() -> Box<[Option<Database>]> {
        Box::from([
            Some(database("a")),
            Some(database("b")),
            Some(database("c")),
        ])
    }

    fn route(first: u64, last: u64, database: usize) -> Route {
        Route {
            range: Range {
                first: RouteHash(first),
                last: RouteHash(last),
            },
            database: DatabaseId(database),
        }
    }

    fn range(first: u64, last: u64) -> Range {
        Range {
            first: RouteHash(first),
            last: RouteHash(last),
        }
    }

    fn schema_of(routes: &[Route], overrides: HashMap<RouteHash, DatabaseId>) -> Result<Schema> {
        Schema::new(Version(1), 10, routes.into(), overrides, databases())
    }

    /// A holds the lower half of the hash space and B the upper half. C holds nothing.
    fn schema() -> Schema {
        schema_of(
            &[route(0, MIDDLE - 1, 0), route(MIDDLE, u64::MAX, 1)],
            HashMap::new(),
        )
        .expect("the fixture is valid")
    }

    fn routes_of(schema: &Schema) -> Vec<(u64, u64, usize)> {
        schema
            .routes()
            .iter()
            .map(|route| (route.range.first.0, route.range.last.0, route.database.0))
            .collect()
    }

    #[test]
    fn lookup_finds_the_route_that_holds_the_hash() {
        let schema = schema();
        assert_eq!(schema.lookup(RouteHash(0)), DatabaseId(0), "lowest hash");
        assert_eq!(
            schema.lookup(RouteHash(MIDDLE - 1)),
            DatabaseId(0),
            "last hash of the first route"
        );
        assert_eq!(
            schema.lookup(RouteHash(MIDDLE)),
            DatabaseId(1),
            "first hash of the second route"
        );
        assert_eq!(
            schema.lookup(RouteHash(u64::MAX)),
            DatabaseId(1),
            "highest hash"
        );
    }

    #[test]
    fn override_beats_the_route() {
        let hash = RouteHash(5);
        let schema = schema()
            .set_override(hash, DatabaseId(2), Version(2))
            .unwrap();
        assert_eq!(
            schema.lookup(hash),
            DatabaseId(2),
            "the overridden customer moves"
        );
        assert_eq!(
            schema.lookup(RouteHash(6)),
            DatabaseId(0),
            "its neighbour stays"
        );
    }

    #[test]
    fn override_to_the_database_of_its_route_is_accepted() {
        let schema = schema()
            .set_override(RouteHash(5), DatabaseId(0), Version(2))
            .unwrap();
        assert_eq!(
            schema.lookup(RouteHash(5)),
            DatabaseId(0),
            "redundant but harmless"
        );
    }

    #[test]
    fn clearing_an_override_returns_the_customer_to_its_route() {
        let schema = schema()
            .set_override(RouteHash(5), DatabaseId(2), Version(2))
            .unwrap();
        let cleared = schema.clear_override(RouteHash(5), Version(3));
        assert_eq!(
            cleared.lookup(RouteHash(5)),
            DatabaseId(0),
            "back on the route's database"
        );
        let again = cleared.clear_override(RouteHash(5), Version(4));
        assert_eq!(
            again.lookup(RouteHash(5)),
            DatabaseId(0),
            "clearing nothing is fine"
        );
    }

    #[test]
    fn new_refuses_no_routes() {
        let result = schema_of(&[], HashMap::new());
        assert!(
            matches!(result, Err(Error::IncompleteCoverage)),
            "nothing covers the hash space"
        );
    }

    #[test]
    fn new_refuses_a_first_route_that_does_not_start_at_zero() {
        let result = schema_of(&[route(1, u64::MAX, 0)], HashMap::new());
        assert!(
            matches!(result, Err(Error::NotContiguous(0))),
            "hash 0 has no route"
        );
    }

    #[test]
    fn new_refuses_a_gap_between_routes() {
        let result = schema_of(&[route(0, 9, 0), route(11, u64::MAX, 1)], HashMap::new());
        assert!(
            matches!(result, Err(Error::NotContiguous(1))),
            "hash 10 has no route"
        );
    }

    #[test]
    fn new_refuses_an_overlap_between_routes() {
        let result = schema_of(&[route(0, 10, 0), route(10, u64::MAX, 1)], HashMap::new());
        assert!(
            matches!(result, Err(Error::NotContiguous(1))),
            "hash 10 has two routes"
        );
    }

    #[test]
    fn new_refuses_routes_that_stop_short_of_the_top() {
        let result = schema_of(&[route(0, u64::MAX - 1, 0)], HashMap::new());
        assert!(
            matches!(result, Err(Error::IncompleteCoverage)),
            "u64::MAX has no route"
        );
    }

    #[test]
    fn new_refuses_a_route_after_the_top() {
        let result = schema_of(&[route(0, u64::MAX, 0), route(0, 0, 1)], HashMap::new());
        assert!(
            matches!(result, Err(Error::NotContiguous(1))),
            "nothing fits after the top"
        );
    }

    #[test]
    fn new_refuses_an_empty_route() {
        let result = schema_of(&[route(5, 4, 0)], HashMap::new());
        assert!(
            matches!(result, Err(Error::EmptyRoute(0))),
            "first is above last"
        );
    }

    #[test]
    fn new_refuses_neighbours_on_the_same_database() {
        let result = schema_of(&[route(0, 9, 0), route(10, u64::MAX, 0)], HashMap::new());
        assert!(
            matches!(result, Err(Error::UnmergedRoute(1))),
            "they should be one route"
        );
    }

    #[test]
    fn new_refuses_a_route_on_an_unregistered_database() {
        let result = schema_of(&[route(0, u64::MAX, 7)], HashMap::new());
        assert!(
            matches!(result, Err(Error::UnknownDatabase(DatabaseId(7)))),
            "id 7 has no database"
        );
    }

    #[test]
    fn new_refuses_an_override_on_a_removed_database() {
        let databases = Box::from([Some(database("a")), None]);
        let overrides = HashMap::from([(RouteHash(1), DatabaseId(1))]);
        let result = Schema::new(
            Version(1),
            10,
            Box::from([route(0, u64::MAX, 0)]),
            overrides,
            databases,
        );
        assert!(
            matches!(result, Err(Error::UnknownDatabase(DatabaseId(1)))),
            "id 1 was removed"
        );
    }

    #[test]
    fn assign_cuts_a_route_in_the_middle() {
        let schema = schema()
            .assign(range(10, 19), DatabaseId(2), Version(2))
            .unwrap();
        assert_eq!(
            routes_of(&schema),
            [
                (0, 9, 0),
                (10, 19, 2),
                (20, MIDDLE - 1, 0),
                (MIDDLE, u64::MAX, 1)
            ],
            "A is cut around the range"
        );
    }

    #[test]
    fn assign_of_the_upper_half_of_a_route_splits_it() {
        let schema = schema()
            .assign(range(MIDDLE / 2, MIDDLE - 1), DatabaseId(2), Version(2))
            .unwrap();
        assert_eq!(
            routes_of(&schema),
            [
                (0, MIDDLE / 2 - 1, 0),
                (MIDDLE / 2, MIDDLE - 1, 2),
                (MIDDLE, u64::MAX, 1)
            ],
            "A keeps its lower half and C takes the rest"
        );
    }

    #[test]
    fn assign_of_a_whole_route_joins_the_equal_neighbour() {
        let schema = schema()
            .assign(range(MIDDLE, u64::MAX), DatabaseId(0), Version(2))
            .unwrap();
        assert_eq!(
            routes_of(&schema),
            [(0, u64::MAX, 0)],
            "A now holds everything, as one route"
        );
    }

    #[test]
    fn assign_across_routes_replaces_the_overlap() {
        let schema = schema()
            .assign(range(MIDDLE - 5, MIDDLE + 4), DatabaseId(2), Version(2))
            .unwrap();
        assert_eq!(
            routes_of(&schema),
            [
                (0, MIDDLE - 6, 0),
                (MIDDLE - 5, MIDDLE + 4, 2),
                (MIDDLE + 5, u64::MAX, 1)
            ],
            "both routes give up their edge"
        );
    }

    #[test]
    fn assign_at_both_ends_of_the_hash_space() {
        let schema = schema()
            .assign(range(0, 0), DatabaseId(2), Version(2))
            .unwrap()
            .assign(range(u64::MAX, u64::MAX), DatabaseId(2), Version(3))
            .unwrap();
        assert_eq!(
            schema.lookup(RouteHash(0)),
            DatabaseId(2),
            "the lowest hash moved"
        );
        assert_eq!(
            schema.lookup(RouteHash(u64::MAX)),
            DatabaseId(2),
            "the highest hash moved"
        );
        assert_eq!(
            schema.lookup(RouteHash(1)),
            DatabaseId(0),
            "the hash next to the lowest stayed"
        );
    }

    #[test]
    fn assign_of_what_is_already_there_changes_no_route() {
        let before = schema();
        let after = before
            .assign(range(3, 8), DatabaseId(0), Version(2))
            .unwrap();
        assert_eq!(
            routes_of(&after),
            routes_of(&before),
            "the routes are the same"
        );
        assert_eq!(after.version(), Version(2), "but the version moved");
    }

    #[test]
    fn assign_refuses_an_empty_range() {
        let result = schema().assign(range(9, 8), DatabaseId(2), Version(2));
        assert!(
            matches!(result, Err(Error::EmptyRange)),
            "first is above last"
        );
    }

    #[test]
    fn assign_refuses_an_unregistered_database() {
        let result = schema().assign(range(0, 9), DatabaseId(3), Version(2));
        assert!(
            matches!(result, Err(Error::UnknownDatabase(DatabaseId(3)))),
            "id 3 has no database"
        );
    }

    #[test]
    fn database_used_by_a_route_cannot_be_removed() {
        let result = schema().remove_database(DatabaseId(1), Version(2));
        assert!(
            matches!(result, Err(Error::DatabaseInUse(DatabaseId(1)))),
            "B holds the upper half"
        );
    }

    #[test]
    fn database_used_only_by_an_override_cannot_be_removed() {
        let schema = schema()
            .set_override(RouteHash(1), DatabaseId(2), Version(2))
            .unwrap();
        let result = schema.remove_database(DatabaseId(2), Version(3));
        assert!(
            matches!(result, Err(Error::DatabaseInUse(DatabaseId(2)))),
            "C holds one customer"
        );
    }

    #[test]
    fn removing_an_unused_database_leaves_its_id_taken() {
        let removed = schema().remove_database(DatabaseId(2), Version(2)).unwrap();
        assert!(removed.database(DatabaseId(2)).is_none(), "C is gone");
        assert_eq!(
            removed.databases().len(),
            3,
            "the slot stays, so the id is never reused"
        );
    }

    #[test]
    fn removing_an_unknown_database_fails() {
        let result = schema().remove_database(DatabaseId(9), Version(2));
        assert!(
            matches!(result, Err(Error::UnknownDatabase(DatabaseId(9)))),
            "id 9 never existed"
        );
    }

    #[test]
    fn added_database_gets_the_next_id_even_after_a_removal() {
        let removed = schema().remove_database(DatabaseId(2), Version(2)).unwrap();
        let (schema, id) = removed.add_database(database("d"), Version(3));
        assert_eq!(id, DatabaseId(3), "id 2 is not reused");
        assert!(
            schema.database(id).is_some(),
            "the new database is registered"
        );
    }

    #[test]
    fn new_refuses_lock_bits_outside_one_to_sixteen() {
        for bits in [0, 17, 64] {
            let result = Schema::new(
                Version(1),
                bits,
                Box::from([route(0, u64::MAX, 0)]),
                HashMap::new(),
                databases(),
            );
            assert!(
                matches!(result, Err(Error::InvalidLockBits(found)) if found == bits),
                "{bits} bits is out of range"
            );
        }
    }

    #[test]
    fn lock_bits_change_keeps_the_routes() {
        let before = schema();
        let after = before.set_lock_bits(12, Version(2)).unwrap();
        assert_eq!(after.lock_bits(), 12, "the grid is finer");
        assert_eq!(routes_of(&after), routes_of(&before), "routes stay");
        assert!(
            matches!(
                before.set_lock_bits(17, Version(3)),
                Err(Error::InvalidLockBits(17))
            ),
            "too fine is refused"
        );
    }
}
