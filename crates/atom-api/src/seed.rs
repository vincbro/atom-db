//! Deterministic test data: customers with a skewed share of the rows.
//!
//! The same [`Config`] always gives the same rows, so every compared run starts
//! from the same data. The skew has three tiers, so a few hot customers hold a
//! large share and most customers are small: the first [`HOT_CUSTOMERS`] hold 20
//! percent of the sessions together, the next 1 percent of customers hold 30
//! percent, and the rest share the other 50 percent. A customer's id decides its
//! tier and its hash decides where it lives, so every tier is spread over the hash space.

use std::fmt::Write as _;

use atom_core::{Range, RouteKey};
use sqlx::{PgPool, postgres::PgPoolCopyExt as _};

use crate::{
    customer::{self, CustomerId},
    error::Result,
    schema,
};

/// Customers that hold 20 percent of the sessions together.
pub const HOT_CUSTOMERS: u32 = 10;
const HOT_PERCENT: u64 = 20;
const WARM_PERCENT: u64 = 30;
const MAX_VEHICLES: u64 = 4;
/// The first session starts here (2025-01-01) and the rest within a year.
const FIRST_START_MS: i64 = 1_735_689_600_000;
const YEAR_MS: u64 = 365 * 24 * 3_600 * 1_000;
const MAX_DURATION_MS: u64 = 8 * 3_600 * 1_000;
/// One session in this many is still open.
const OPEN_ONE_IN: u64 = 50;
/// Bytes buffered before they are sent to the server.
const FLUSH_BYTES: usize = 4 << 20;

/// What to generate. The sessions per customer is an average, since the skew gives the
/// hot customers many more and the rest fewer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub seed: u64,
    pub customers: u32,
    pub sessions_per_customer: u32,
    /// Only the rows of customers whose hash is in here are written, for one shard of
    /// several. They are the same rows, ids included, as in a seed of everything.
    pub range: Range,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            seed: 1,
            customers: 100_000,
            sessions_per_customer: 30,
            range: Range::ALL,
        }
    }
}

/// How many rows of each table were written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Summary {
    pub customers: i64,
    pub vehicles: i64,
    pub sessions: i64,
}

/// How many rows one customer has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Plan {
    customer: u32,
    vehicles: u32,
    sessions: u64,
}

/// `SplitMix64`, a fixed, tiny generator, so the data never changes with a dependency.
#[derive(Debug)]
struct SplitMix64(u64);

impl SplitMix64 {
    /// A stream of its own for one customer and one purpose.
    fn new(seed: u64, customer: u32, stream: u64) -> Self {
        let mut random = Self(seed ^ (u64::from(customer) << 20) ^ (stream << 56));
        // the first outputs of nearby seeds are alike, so burn them
        random.next();
        random.next();
        random
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    /// A number below `bound`, which is at least 1.
    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }
}

#[derive(Debug)]
struct Generator {
    config: Config,
    hot: u32,
    warm: u32,
}

impl Generator {
    fn new(config: Config) -> Self {
        let hot = HOT_CUSTOMERS.min(config.customers);
        let warm = (config.customers / 100).min(config.customers - hot);
        Self { config, hot, warm }
    }

    fn rest(&self) -> u32 {
        self.config.customers - self.hot - self.warm
    }

    fn total_sessions(&self) -> u64 {
        u64::from(self.config.customers) * u64::from(self.config.sessions_per_customer)
    }

    fn plan(&self, customer: u32) -> Plan {
        let mut random = SplitMix64::new(self.config.seed, customer, 0);
        let vehicles = 1 + u32::try_from(random.below(MAX_VEHICLES)).expect("below four");
        let total = self.total_sessions();
        let sessions = if customer <= self.hot {
            total * HOT_PERCENT / 100 / u64::from(self.hot)
        } else if customer <= self.hot + self.warm {
            total * WARM_PERCENT / 100 / u64::from(self.warm)
        } else {
            let average = total * (100 - HOT_PERCENT - WARM_PERCENT) / 100 / u64::from(self.rest());
            1 + random.below((2 * average).max(1))
        };
        Plan {
            customer,
            vehicles,
            sessions,
        }
    }

    fn plans(&self) -> impl Iterator<Item = Plan> + '_ {
        (1..=self.config.customers).map(|customer| self.plan(customer))
    }

    fn holds(&self, plan: Plan) -> bool {
        let hash = CustomerId(i64::from(plan.customer)).route_hash();
        self.config.range.contains(hash)
    }

    /// The plans of the customers whose rows are written.
    fn held(&self) -> impl Iterator<Item = Plan> + '_ {
        self.plans().filter(|&plan| self.holds(plan))
    }

    /// The sessions to write, numbered as in a seed of everything: every customer's
    /// are counted, so an id does not depend on the range.
    fn numbered_sessions(&self) -> impl Iterator<Item = String> + '_ {
        self.plans()
            .flat_map(|plan| {
                let held = self.holds(plan);
                self.session_lines(plan).map(move |line| (held, line))
            })
            .zip(1_u64..)
            .filter(|((held, _), _)| *held)
            .map(|((_, line), session)| line(session))
    }

    fn customer_line(plan: Plan) -> String {
        let id = CustomerId(i64::from(plan.customer));
        format!(
            "{}\tcustomer-{}\t{}",
            id.0,
            id.0,
            customer::hash_column(id.route_hash())
        )
    }

    fn vehicle_lines(&self, plan: Plan) -> impl Iterator<Item = String> + use<> {
        let id = CustomerId(i64::from(plan.customer));
        let hash = customer::hash_column(id.route_hash());
        let mut random = SplitMix64::new(self.config.seed, plan.customer, 1);
        (1..=plan.vehicles).map(move |vehicle| {
            let letters = random.below(26 * 26 * 26);
            let digits = random.below(1_000);
            let plate = format!(
                "{}{}{}{digits:03}",
                letter(letters % 26),
                letter(letters / 26 % 26),
                letter(letters / 676),
            );
            format!("{vehicle}\t{}\t{plate}\t{hash}", id.0)
        })
    }

    /// The rows of one customer's sessions, without the session id, which the caller numbers.
    fn session_lines(
        &self,
        plan: Plan,
    ) -> impl Iterator<Item = impl FnOnce(u64) -> String + use<>> + use<> {
        let id = CustomerId(i64::from(plan.customer));
        let hash = customer::hash_column(id.route_hash());
        let mut random = SplitMix64::new(self.config.seed, plan.customer, 2);
        (0..plan.sessions).map(move |_| {
            let vehicle = 1 + random.below(u64::from(plan.vehicles));
            let started = FIRST_START_MS
                + i64::try_from(random.below(YEAR_MS)).expect("a year of milliseconds fits");
            let duration = 1 + random.below(MAX_DURATION_MS);
            let open = random.below(OPEN_ONE_IN) == 0;
            let ended = if open {
                "\\N".to_owned()
            } else {
                (started + i64::try_from(duration).expect("hours of milliseconds fit")).to_string()
            };
            move |session| format!("{session}\t{}\t{vehicle}\t{started}\t{ended}\t{hash}", id.0)
        })
    }
}

fn letter(index: u64) -> char {
    char::from(b'A' + u8::try_from(index).expect("below 26"))
}

/// Drops the tables if they exist, creates them and fills them from `config`.
pub async fn run(pool: &PgPool, config: Config) -> Result<Summary> {
    let generator = Generator::new(config);
    schema::drop_all(pool).await?;
    schema::create(pool).await?;

    let customers = copy_rows(
        pool,
        "COPY customers (id, name, route_hash) FROM STDIN",
        generator.held().map(Generator::customer_line),
    )
    .await?;
    let vehicles = copy_rows(
        pool,
        "COPY vehicles (id, customer_id, plate, route_hash) FROM STDIN",
        generator
            .held()
            .flat_map(|plan| generator.vehicle_lines(plan)),
    )
    .await?;
    let sessions = copy_rows(
        pool,
        "COPY parking_sessions (id, customer_id, vehicle_id, started_ms, ended_ms, route_hash) FROM STDIN",
        generator.numbered_sessions(),
    )
    .await?;

    // the next session a client starts takes the id after the generated ones, those of
    // the other shards included
    let generated: u64 = generator.plans().map(|plan| plan.sessions).sum();
    sqlx::query("SELECT setval('parking_session_ids', $1, false)")
        .bind(generated.cast_signed() + 1)
        .execute(pool)
        .await?;
    sqlx::raw_sql("ANALYZE").execute(pool).await?;
    Ok(Summary {
        customers,
        vehicles,
        sessions,
    })
}

/// Streams `rows`, one per line in COPY's text format, into the table `statement` names.
async fn copy_rows(
    pool: &PgPool,
    statement: &str,
    rows: impl Iterator<Item = String>,
) -> Result<i64> {
    let mut copy = pool.copy_in_raw(statement).await?;
    let mut buffer = String::with_capacity(FLUSH_BYTES + 1024);
    let mut count: i64 = 0;
    for row in rows {
        writeln!(buffer, "{row}").expect("writing to a String cannot fail");
        count += 1;
        if buffer.len() >= FLUSH_BYTES {
            copy.send(buffer.as_bytes()).await?;
            buffer.clear();
        }
    }
    copy.send(buffer.as_bytes()).await?;
    copy.finish().await?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use std::iter;

    use super::*;

    const SMALL: Config = Config {
        seed: 7,
        customers: 2_000,
        sessions_per_customer: 20,
        range: Range::ALL,
    };

    fn lines(config: Config) -> Vec<String> {
        let generator = Generator::new(config);
        generator
            .plans()
            .flat_map(|plan| {
                let customer = Generator::customer_line(plan);
                let vehicles = generator.vehicle_lines(plan);
                let sessions = generator.session_lines(plan).map(|line| line(0));
                iter::once(customer).chain(vehicles).chain(sessions)
            })
            .collect()
    }

    #[test]
    fn same_config_gives_the_same_rows() {
        assert_eq!(lines(SMALL), lines(SMALL), "a run can be repeated");
    }

    #[test]
    fn another_seed_gives_other_rows() {
        let other = Config { seed: 8, ..SMALL };
        assert_ne!(lines(SMALL), lines(other), "the seed matters");
    }

    #[test]
    fn hot_customers_hold_their_share_of_the_sessions() {
        let generator = Generator::new(SMALL);
        let total: u64 = generator.plans().map(|plan| plan.sessions).sum();
        let hot: u64 = generator.plans().take(10).map(|plan| plan.sessions).sum();
        let expected = generator.total_sessions();
        assert!(
            total.abs_diff(expected) * 10 < expected,
            "the total is within 10 percent of customers x sessions: {total} against {expected}"
        );
        assert!(
            (18..=22).contains(&(hot * 100 / total)),
            "ten customers hold about 20 percent: {hot} of {total}"
        );
    }

    #[test]
    fn every_customer_has_a_vehicle_and_a_session() {
        let generator = Generator::new(SMALL);
        assert!(
            generator
                .plans()
                .all(|plan| plan.vehicles >= 1 && plan.sessions >= 1),
            "no customer is empty"
        );
    }

    #[test]
    fn few_customers_do_not_break_the_tiers() {
        for customers in [1, 2, 10, 11, 50] {
            let generator = Generator::new(Config { customers, ..SMALL });
            assert_eq!(
                generator.plans().count(),
                customers as usize,
                "{customers} customers"
            );
        }
    }

    #[test]
    fn the_shards_of_a_seed_are_the_whole_seed_split_by_hash() {
        let sessions = |range| {
            let generator = Generator::new(Config { range, ..SMALL });
            generator.numbered_sessions().collect::<Vec<_>>()
        };
        let half = |index| Range::equal_part(index, 2).expect("a half");
        let (low, high) = (sessions(half(0)), sessions(half(1)));
        assert!(!low.is_empty() && !high.is_empty(), "both halves hold rows");
        let mut joined: Vec<String> = low.into_iter().chain(high).collect();
        let mut whole = sessions(Range::ALL);
        joined.sort();
        whole.sort();
        assert_eq!(joined, whole, "the same rows and ids, each on one shard");
    }
}
