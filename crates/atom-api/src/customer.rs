use atom_core::{RouteHash, RouteKey};

/// A customer, the unit of routing: all of a customer's rows live on one database.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CustomerId(pub i64);

impl RouteKey for CustomerId {
    fn route_hash(&self) -> RouteHash {
        RouteHash::of_bytes(&self.0.to_be_bytes())
    }
}

/// The value stored in a `route_hash` column: the same 64 bits, read as signed.
#[must_use]
pub fn hash_column(hash: RouteHash) -> i64 {
    i64::from_ne_bytes(hash.0.to_ne_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_column_keeps_every_bit() {
        assert_eq!(hash_column(RouteHash(0)), 0, "the bottom");
        assert_eq!(hash_column(RouteHash(u64::MAX)), -1, "the top reads as -1");
        assert_eq!(
            hash_column(RouteHash(1 << 63)),
            i64::MIN,
            "the sign bit alone"
        );
    }

    #[test]
    fn route_hash_is_fixed_for_a_customer() {
        assert_eq!(
            CustomerId(1).route_hash(),
            RouteHash::of_bytes(&1_i64.to_be_bytes()),
            "stored rows depend on the id bytes never changing"
        );
    }
}
