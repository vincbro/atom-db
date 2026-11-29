//! Random grants and reads, checked against a model that keeps the highest end.

use proptest::{collection, prelude::*};

use super::*;

#[derive(Clone, Debug)]
enum Operation {
    Grant { from_ms: u64, ttl_ms: u32 },
    Read { now_ms: u64 },
}

fn operation() -> impl Strategy<Value = Operation> {
    prop_oneof![
        (0..1_000_u64, 0..500_u32)
            .prop_map(|(from_ms, ttl_ms)| Operation::Grant { from_ms, ttl_ms }),
        (0..1_600_u64).prop_map(|now_ms| Operation::Read { now_ms }),
        Just(Operation::Grant {
            from_ms: 1_000,
            ttl_ms: u32::MAX
        }),
    ]
}

proptest! {
    #[test]
    fn the_lease_matches_the_model(operations in collection::vec(operation(), 1..80)) {
        let lease = Lease::new();
        let mut end = 0_u64;
        for operation in &operations {
            match *operation {
                Operation::Grant { from_ms, ttl_ms } => {
                    let before = lease.end_ms();
                    lease.grant(from_ms, ttl_ms);
                    end = end.max(from_ms + u64::from(ttl_ms));
                    prop_assert!(lease.end_ms() >= before, "the end never goes down");
                }
                Operation::Read { now_ms } => {
                    prop_assert_eq!(lease.runs_at(now_ms), now_ms < end, "runs exactly until the end");
                }
            }
            prop_assert_eq!(lease.end_ms(), end, "the end is the highest grant");
        }
    }
}
