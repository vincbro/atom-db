//! Random operations on a schema, checked against a naive model.
//!
//! The schema's own invariant check runs after every operation. On top of that
//! each step compares lookups with a model that paints ranges one over the
//! other, so a lookup is wrong or the routes have a hole the moment they
//! disagree.

use std::result;

use proptest::{collection, prelude::*, test_runner::TestCaseError};

use super::*;
use crate::strategies;

// two more than the databases ever added in one case, so unknown ids come up
const DATABASE_IDS: usize = 8;

type Outcome = result::Result<(), TestCaseError>;

#[derive(Clone, Debug)]
enum Operation {
    Assign { range: Range, database: usize },
    SetOverride { hash: RouteHash, database: usize },
    ClearOverride { hash: RouteHash },
    AddDatabase,
    RemoveDatabase { database: usize },
    SetLockBits { bits: u8 },
}

fn operation() -> impl Strategy<Value = Operation> {
    let database = 0..DATABASE_IDS;
    prop_oneof![
        3 => (strategies::range(), database.clone())
            .prop_map(|(range, database)| Operation::Assign { range, database }),
        1 => (strategies::route_hash(), database.clone())
            .prop_map(|(hash, database)| Operation::SetOverride { hash, database }),
        1 => strategies::route_hash().prop_map(|hash| Operation::ClearOverride { hash }),
        1 => Just(Operation::AddDatabase),
        1 => database.prop_map(|database| Operation::RemoveDatabase { database }),
        1 => (0_u8..=20).prop_map(|bits| Operation::SetLockBits { bits }),
    ]
}

/// Ranges painted one over the other, last write wins, plus what an override says.
struct Model {
    painted: Vec<(Range, DatabaseId)>,
    overrides: HashMap<RouteHash, DatabaseId>,
    alive: Vec<bool>,
    lock_bits: u8,
}

impl Model {
    fn new() -> Self {
        Self {
            painted: vec![(whole(), DatabaseId(0))],
            overrides: HashMap::new(),
            alive: vec![true],
            lock_bits: 10,
        }
    }

    fn painted_lookup(&self, hash: RouteHash) -> DatabaseId {
        self.painted
            .iter()
            .rev()
            .find(|(range, _)| range.contains(hash))
            .map(|&(_, database)| database)
            .expect("the first painting covers the whole hash space")
    }

    fn lookup(&self, hash: RouteHash) -> DatabaseId {
        self.overrides
            .get(&hash)
            .copied()
            .unwrap_or_else(|| self.painted_lookup(hash))
    }

    /// Every hash where a painting starts or ends. A piece of the hash space that
    /// nothing later painted over starts at one of them or right after one.
    fn boundaries(&self) -> Vec<u64> {
        let mut boundaries = vec![0, u64::MAX];
        for (range, _) in &self.painted {
            boundaries.extend([range.first.0, range.last.0]);
        }
        boundaries.extend(self.overrides.keys().map(|hash| hash.0));
        boundaries
    }

    fn in_use(&self, id: DatabaseId) -> bool {
        let on_a_run = self
            .boundaries()
            .iter()
            .flat_map(|&boundary| [boundary, boundary.saturating_add(1)])
            .any(|hash| self.painted_lookup(RouteHash(hash)) == id);
        on_a_run || self.overrides.values().any(|&used| used == id)
    }

    fn is_alive(&self, id: DatabaseId) -> bool {
        self.alive.get(id.0).copied().unwrap_or(false)
    }
}

/// The schema an operation built, or a failed case saying what should have been accepted.
fn accepted(result: Result<Schema>, what: &str) -> result::Result<Schema, TestCaseError> {
    result.map_err(|error| TestCaseError::fail(format!("{what}, but got: {error}")))
}

fn database(index: usize) -> Database {
    Database {
        name: format!("db{index}").into(),
        url: format!("postgres://db{index}").into(),
    }
}

fn whole() -> Range {
    Range {
        first: RouteHash(0),
        last: RouteHash(u64::MAX),
    }
}

fn start() -> Schema {
    Schema::new(
        Version(0),
        10,
        Box::from([Route {
            range: whole(),
            database: DatabaseId(0),
        }]),
        HashMap::new(),
        Box::from([Some(database(0))]),
    )
    .expect("one route over everything is valid")
}

fn assign(
    schema: &mut Schema,
    model: &mut Model,
    range: Range,
    database: DatabaseId,
    version: Version,
) -> Outcome {
    let result = schema.assign(range, database, version);
    if range.first > range.last {
        prop_assert!(
            matches!(result, Err(Error::EmptyRange)),
            "an empty range is refused: {result:?}"
        );
    } else if !model.is_alive(database) {
        prop_assert!(
            matches!(result, Err(Error::UnknownDatabase(_))),
            "a dead database is refused: {result:?}"
        );
    } else {
        *schema = accepted(result, "a valid assignment")?;
        model.painted.push((range, database));
    }
    Ok(())
}

fn set_override(
    schema: &mut Schema,
    model: &mut Model,
    hash: RouteHash,
    database: DatabaseId,
    version: Version,
) -> Outcome {
    let result = schema.set_override(hash, database, version);
    if model.is_alive(database) {
        *schema = accepted(result, "a valid override")?;
        model.overrides.insert(hash, database);
    } else {
        prop_assert!(
            matches!(result, Err(Error::UnknownDatabase(_))),
            "a dead database is refused: {result:?}"
        );
    }
    Ok(())
}

fn add_database(schema: &mut Schema, model: &mut Model, version: Version) -> Outcome {
    let (next, id) = schema.add_database(database(model.alive.len()), version);
    prop_assert_eq!(
        id,
        DatabaseId(model.alive.len()),
        "ids are handed out in order"
    );
    *schema = next;
    model.alive.push(true);
    Ok(())
}

fn remove_database(
    schema: &mut Schema,
    model: &mut Model,
    id: DatabaseId,
    version: Version,
) -> Outcome {
    let result = schema.remove_database(id, version);
    if !model.is_alive(id) {
        prop_assert!(
            matches!(result, Err(Error::UnknownDatabase(_))),
            "an unknown database is refused: {result:?}"
        );
    } else if model.in_use(id) {
        prop_assert!(
            matches!(result, Err(Error::DatabaseInUse(_))),
            "a used database is refused: {result:?}"
        );
    } else {
        *schema = accepted(result, "an unused database goes")?;
        model.alive[id.0] = false;
    }
    Ok(())
}

fn set_lock_bits(schema: &mut Schema, model: &mut Model, bits: u8, version: Version) -> Outcome {
    let result = schema.set_lock_bits(bits, version);
    if (1..=MAX_LOCK_BITS).contains(&bits) {
        *schema = accepted(result, "a grid of 1 to 16 bits is valid")?;
        model.lock_bits = bits;
    } else {
        prop_assert!(
            matches!(result, Err(Error::InvalidLockBits(found)) if found == bits),
            "{bits} lock bits is refused: {result:?}"
        );
    }
    Ok(())
}

fn apply(
    schema: &mut Schema,
    model: &mut Model,
    operation: &Operation,
    version: Version,
) -> Outcome {
    match *operation {
        Operation::Assign { range, database } => {
            assign(schema, model, range, DatabaseId(database), version)
        }
        Operation::SetOverride { hash, database } => {
            set_override(schema, model, hash, DatabaseId(database), version)
        }
        Operation::ClearOverride { hash } => {
            *schema = schema.clear_override(hash, version);
            model.overrides.remove(&hash);
            Ok(())
        }
        Operation::AddDatabase => add_database(schema, model, version),
        Operation::RemoveDatabase { database } => {
            remove_database(schema, model, DatabaseId(database), version)
        }
        Operation::SetLockBits { bits } => set_lock_bits(schema, model, bits, version),
    }
}

fn check(schema: &Schema, model: &Model, probes: &[RouteHash]) -> Outcome {
    schema.check_invariants();
    // what a decoder does with the encoded schema must accept every schema an operation made
    let decoded = Schema::new(
        schema.version(),
        schema.lock_bits(),
        schema.routes().into(),
        schema.overrides().clone(),
        schema.databases().into(),
    );
    prop_assert!(
        decoded.is_ok(),
        "the decoder accepts what the operations build: {:?}",
        decoded.err()
    );
    prop_assert_eq!(
        schema.lock_bits(),
        model.lock_bits,
        "the grid is the last valid one asked for"
    );

    let hashes = model
        .boundaries()
        .into_iter()
        .chain(probes.iter().map(|probe| probe.0));
    for hash in hashes.flat_map(|hash| [hash, hash.saturating_add(1), hash.saturating_sub(1)]) {
        let hash = RouteHash(hash);
        let found = schema.lookup(hash);
        prop_assert_eq!(
            found,
            model.lookup(hash),
            "lookup of {:?} disagrees with the model",
            hash
        );
        prop_assert!(
            schema.database(found).is_some(),
            "lookup of {hash:?} found no registered database"
        );
    }
    Ok(())
}

proptest! {
    #[test]
    fn random_operations_keep_every_hash_on_one_registered_database(
        operations in collection::vec(operation(), 0..60),
        probes in collection::vec(strategies::route_hash(), 0..8),
    ) {
        let mut schema = start();
        let mut model = Model::new();
        for (step, operation) in (1..).zip(operations) {
            apply(&mut schema, &mut model, &operation, Version(step))?;
            check(&schema, &model, &probes)?;
        }
    }
}
