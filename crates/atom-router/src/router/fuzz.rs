//! Random calls on a router, checked against a plain model.
//!
//! The router's own invariant check runs after every call. On top of that each
//! step compares the router with a model that only counts versions and tracks
//! moves, and a restart in the middle of a sequence must bring back exactly what
//! the model says survives it: the version and the moves, but no clients.

use std::{collections::HashMap, fmt::Display, result};

use atom_core::{Area, Cell, Database, Message, Reason, RouteHash};
use proptest::{collection, prelude::*, test_runner::TestCaseError};

use super::{tests::first_schema, *};
use crate::store::MemoryStore;

type Outcome = result::Result<(), TestCaseError>;

const CONFIG: Config = Config {
    ttl_ms: 1_000,
    margin_ms: 100,
};
/// The lock grid of `first_schema` has 16 cells.
const CELLS: u32 = 16;

#[derive(Clone, Debug)]
enum Operation {
    AddDatabase,
    Assign {
        first: u64,
        last: u64,
        database: usize,
    },
    Hello {
        client: u64,
        version: u64,
    },
    Ack {
        client: u64,
        version: u64,
    },
    Check {
        version: u64,
    },
    Disconnect {
        client: u64,
    },
    Renew {
        client: u64,
    },
    BeginMove {
        first: u32,
        last: u32,
    },
    Advance {
        index: usize,
        step: MoveStep,
    },
    Unlock {
        index: usize,
    },
    LockFrame {
        index: usize,
    },
    Expire {
        after: u64,
    },
    Restart,
}

fn step() -> impl Strategy<Value = MoveStep> {
    prop_oneof![
        Just(MoveStep::Copying),
        Just(MoveStep::Locked),
        Just(MoveStep::Done),
        Just(MoveStep::Aborted),
    ]
}

fn operation() -> impl Strategy<Value = Operation> {
    prop_oneof![
        2 => Just(Operation::AddDatabase),
        2 => (any::<u64>(), any::<u64>(), 0..4_usize)
            .prop_map(|(first, last, database)| Operation::Assign { first, last, database }),
        3 => (0..4_u64, 0..8_u64).prop_map(|(client, version)| Operation::Hello { client, version }),
        3 => (0..4_u64, 0..8_u64).prop_map(|(client, version)| Operation::Ack { client, version }),
        1 => (0..4_u64).prop_map(|client| Operation::Renew { client }),
        2 => (0..8_u64).prop_map(|version| Operation::Check { version }),
        2 => (0..4_u64).prop_map(|client| Operation::Disconnect { client }),
        3 => (0..CELLS, 0..CELLS).prop_map(|(first, last)| Operation::BeginMove { first, last }),
        3 => (any::<usize>(), step()).prop_map(|(index, step)| Operation::Advance { index, step }),
        2 => any::<usize>().prop_map(|index| Operation::Unlock { index }),
        2 => any::<usize>().prop_map(|index| Operation::LockFrame { index }),
        2 => (0..2_000_u64).prop_map(|after| Operation::Expire { after }),
        1 => Just(Operation::Restart),
    ]
}

fn area(first: u32, last: u32) -> Area {
    let (first, last) = (Cell(first.min(last)), Cell(first.max(last)));
    if first == last {
        Area::Cell(first)
    } else {
        Area::Cells { first, last }
    }
}

/// What the router should hold, worked out without it.
struct Model {
    version: u64,
    clients: HashMap<u64, u64>,
    /// The disconnected clients, each with when its lease ends.
    gone: HashMap<u64, u64>,
    /// When each client's lease was last renewed.
    renewed: HashMap<u64, u64>,
    moves: Vec<(MoveId, MoveStep, Area)>,
}

struct Harness {
    router: Option<Router<MemoryStore>>,
    model: Model,
    clock: u64,
}

impl Harness {
    fn router(&mut self) -> &mut Router<MemoryStore> {
        self.router
            .as_mut()
            .expect("the router is only taken during a restart")
    }

    fn run(&mut self, operation: &Operation) -> Outcome {
        self.clock += 1;
        let now = self.clock;
        match *operation {
            Operation::AddDatabase => {
                let router = self.router();
                let next = router.next_version();
                let database = Database {
                    name: "db".into(),
                    url: "postgres://db".into(),
                };
                let schema = router.schema().add_database(database, next).0;
                router.install(schema, now).map_err(fail)?;
                self.model.version += 1;
            }
            Operation::Assign {
                first,
                last,
                database,
            } => {
                let router = self.router();
                let range = atom_core::Range {
                    first: RouteHash(first),
                    last: RouteHash(last),
                };
                let next = router.next_version();
                let Ok(schema) =
                    router
                        .schema()
                        .assign(range, atom_core::DatabaseId(database), next)
                else {
                    return Ok(());
                };
                router.install(schema, now).map_err(fail)?;
                self.model.version += 1;
            }
            Operation::Hello { client, version } => self.hello(client, version, now)?,
            Operation::Ack { client, version } => self.ack(client, version, now)?,
            Operation::Renew { client } => {
                let result = self.router().renew(ClientId(client), now);
                if result.is_ok() {
                    self.model.renew(client, now);
                }
                prop_assert_eq!(
                    result.is_ok(),
                    self.model.clients.contains_key(&client),
                    "only a known client renews"
                );
            }
            Operation::Check { version } => self.check(version)?,
            Operation::Disconnect { client } => self.disconnect(client, now),
            Operation::LockFrame { index } => self.lock_frame(index)?,
            Operation::Expire { after } => {
                self.clock += after;
                let later = self.clock;
                self.router().expire(later);
                self.model.expire(later);
            }
            Operation::BeginMove { first, last } => self.begin_move(area(first, last), now)?,
            Operation::Advance { index, step } => self.advance(index, step, now)?,
            Operation::Unlock { index } => self.unlock(index, now)?,
            Operation::Restart => self.restart(now)?,
        }
        self.compare()
    }

    fn hello(&mut self, client: u64, version: u64, now: u64) -> Outcome {
        let result = self.router().hello(ClientId(client), Version(version), now);
        if version > self.model.version {
            prop_assert!(
                matches!(result, Err(Error::ClientAhead { .. })),
                "ahead is refused, got {result:?}"
            );
            return Ok(());
        }
        let reply = result.map_err(fail)?;
        prop_assert_eq!(
            reply.is_some(),
            version < self.model.version,
            "only a client that is behind gets a schema"
        );
        self.model.clients.insert(client, version);
        self.model.renewed.insert(client, now);
        self.model.gone.remove(&client);
        Ok(())
    }

    fn disconnect(&mut self, client: u64, now: u64) {
        self.router().disconnect(ClientId(client), now);
        if self.model.clients.contains_key(&client) {
            let lease = u64::from(CONFIG.ttl_ms + CONFIG.margin_ms);
            let end = self.model.renewed[&client] + lease;
            self.model.gone.insert(client, end);
        }
        self.model.expire(now);
    }

    fn lock_frame(&mut self, index: usize) -> Outcome {
        if self.model.moves.is_empty() {
            return Ok(());
        }
        let (id, ..) = self.model.moves[index % self.model.moves.len()];
        self.router().lock_frame(id, 100).map_err(fail)?;
        Ok(())
    }

    fn ack(&mut self, client: u64, version: u64, now: u64) -> Outcome {
        let result = self.router().ack(ClientId(client), Version(version), now);
        if version > self.model.version {
            prop_assert!(
                matches!(result, Err(Error::ClientAhead { .. })),
                "ahead is refused, got {result:?}"
            );
            return Ok(());
        }
        let Some(held) = self.model.clients.get_mut(&client) else {
            prop_assert!(
                matches!(result, Err(Error::UnknownClient(_))),
                "an unknown client, got {result:?}"
            );
            return Ok(());
        };
        result.map_err(fail)?;
        *held = (*held).max(version);
        Ok(())
    }

    fn check(&mut self, version: u64) -> Outcome {
        let result = self.router().check(Version(version));
        if version > self.model.version {
            prop_assert!(
                matches!(result, Err(Error::ClientAhead { .. })),
                "ahead is refused, got {result:?}"
            );
            return Ok(());
        }
        let frame = result.map_err(fail)?;
        let Ok(Some((message, _))) = Message::decode(&frame) else {
            return Err(TestCaseError::fail("the router sends whole, valid frames"));
        };
        prop_assert_eq!(
            matches!(message, Message::Schema { .. }),
            version < self.model.version,
            "the schema goes only to a client that is behind"
        );
        Ok(())
    }

    fn begin_move(&mut self, area: Area, now: u64) -> Outcome {
        let held = self
            .model
            .moves
            .iter()
            .any(|(_, step, other)| step.is_active() && other.overlaps(area));
        let result = self.router().begin_move(area, Reason::Split, now);
        if held {
            prop_assert!(
                matches!(result, Err(Error::Overlap(_))),
                "an overlap is refused, got {result:?}"
            );
            return Ok(());
        }
        let record = result.map_err(fail)?;
        let expected = self.model.moves.last().map_or(1, |(id, ..)| id.0 + 1);
        prop_assert_eq!(record.id.0, expected, "ids count up from 1");
        self.model.moves.push((record.id, MoveStep::Copying, area));
        Ok(())
    }

    fn advance(&mut self, index: usize, step: MoveStep, now: u64) -> Outcome {
        if self.model.moves.is_empty() {
            return Ok(());
        }
        let at = index % self.model.moves.len();
        let (id, from, _) = self.model.moves[at];
        let result = self.router().advance_move(id, step, now);
        if from.can_become(step) {
            result.map_err(fail)?;
            self.model.moves[at].1 = step;
        } else {
            prop_assert!(
                matches!(result, Err(Error::IllegalStep { .. })),
                "{from:?} to {step:?}, got {result:?}"
            );
        }
        Ok(())
    }

    fn unlock(&mut self, index: usize, now: u64) -> Outcome {
        if self.model.moves.is_empty() {
            return Ok(());
        }
        let at = index % self.model.moves.len();
        let (id, from, _) = self.model.moves[at];
        let router = self.router();
        let next = router.next_version();
        let database = Database {
            name: "db".into(),
            url: "postgres://db".into(),
        };
        let schema = router.schema().add_database(database, next).0;
        let result = router.unlock(id, schema, now);
        if from.can_become(MoveStep::UnlockSent) {
            result.map_err(fail)?;
            self.model.moves[at].1 = MoveStep::UnlockSent;
            self.model.version += 1;
        } else {
            prop_assert!(
                matches!(result, Err(Error::IllegalStep { .. })),
                "{from:?} cannot unlock, got {result:?}"
            );
        }
        Ok(())
    }

    fn restart(&mut self, now: u64) -> Outcome {
        let store = self
            .router
            .take()
            .expect("the router is only taken here")
            .into_store()
            .map_err(fail)?;
        self.router = Some(Router::open(store, CONFIG, now).map_err(fail)?);
        self.model.clients.clear();
        self.model.gone.clear();
        for (_, step, _) in &mut self.model.moves {
            if matches!(step, MoveStep::Copying | MoveStep::Locked) {
                *step = MoveStep::Aborted;
            }
        }
        Ok(())
    }

    fn compare(&mut self) -> Outcome {
        let version = self.router().schema().version();
        prop_assert_eq!(version.0, self.model.version, "the version");
        let held: Vec<_> = self
            .router()
            .moves()
            .map(|record| (record.id, record.step))
            .collect();
        let expected: Vec<_> = self
            .model
            .moves
            .iter()
            .map(|(id, step, _)| (*id, *step))
            .collect();
        prop_assert_eq!(held, expected, "the moves");
        for client in 0..4_u64 {
            let known = self.router().lease_end_ms(ClientId(client)).is_some();
            prop_assert_eq!(
                known,
                self.model.clients.contains_key(&client),
                "who the router remembers"
            );
        }
        let versions: Vec<_> = self
            .router()
            .audit()
            .map_err(fail)?
            .into_iter()
            .filter_map(|entry| match entry.event {
                AuditEvent::Version(version) => Some(version.0),
                _ => None,
            })
            .collect();
        let all: Vec<_> = (1..=self.model.version).collect();
        prop_assert_eq!(
            versions,
            all,
            "every version is in the audit log, once, in order"
        );
        Ok(())
    }
}

impl Model {
    /// A renewal moves the end of the lease, for a client that has gone too.
    fn renew(&mut self, client: u64, now: u64) {
        self.renewed.insert(client, now);
        if let Some(end) = self.gone.get_mut(&client) {
            *end = now + u64::from(CONFIG.ttl_ms + CONFIG.margin_ms);
        }
    }

    fn expire(&mut self, now: u64) {
        let ended: Vec<u64> = self
            .gone
            .iter()
            .filter(|&(_, &end)| end <= now)
            .map(|(&client, _)| client)
            .collect();
        for client in ended {
            self.gone.remove(&client);
            self.clients.remove(&client);
        }
    }
}

fn fail(error: impl Display) -> TestCaseError {
    TestCaseError::fail(format!("the router refused a call it should take: {error}"))
}

proptest! {
    #[test]
    fn the_router_matches_the_model(operations in collection::vec(operation(), 1..60)) {
        let router = Router::init(MemoryStore::new(), first_schema(), CONFIG, 0).expect("an empty store starts");
        let mut harness = Harness {
            router: Some(router),
            model: Model {
                version: 1,
                clients: HashMap::new(),
                gone: HashMap::new(),
                renewed: HashMap::new(),
                moves: Vec::new(),
            },
            clock: 0,
        };
        for operation in &operations {
            harness.run(operation)?;
        }
    }
}
