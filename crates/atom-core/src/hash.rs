/// The 64-bit hash that decides where a customer lives.
///
/// The top bits pick the vshard, so the hash must be uniform. Every row stores
/// it, so the function behind [`RouteHash::of_bytes`] is part of the stored
/// data: changing it means rehoming every row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RouteHash(pub u64);

impl RouteHash {
    /// Hashes `bytes` with FNV-1a followed by the murmur3 finalizer.
    ///
    /// FNV-1a alone leaves the top bits weak for short inputs, and the
    /// finalizer spreads every input bit over all output bits. Std's
    /// `DefaultHasher` is not used because it may change between releases.
    #[must_use]
    pub fn of_bytes(bytes: &[u8]) -> Self {
        const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
        const FNV_PRIME: u64 = 0x0100_0000_01b3;
        const MIX_FIRST: u64 = 0xff51_afd7_ed55_8ccd;
        const MIX_SECOND: u64 = 0xc4ce_b9fe_1a85_ec53;

        let mut state = FNV_OFFSET;
        for &byte in bytes {
            // wrapping on purpose: both steps are defined modulo 2^64
            state = (state ^ u64::from(byte)).wrapping_mul(FNV_PRIME);
        }
        state ^= state >> 33;
        state = state.wrapping_mul(MIX_FIRST);
        state ^= state >> 33;
        state = state.wrapping_mul(MIX_SECOND);
        state ^= state >> 33;
        Self(state)
    }
}

/// Implemented by an application's customer id type, so that only the
/// application ever sees its own id type.
pub trait RouteKey {
    /// The hash that routes this customer.
    fn route_hash(&self) -> RouteHash;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_stable_across_releases() {
        assert_eq!(
            RouteHash::of_bytes(b""),
            RouteHash(0xefd0_1f60_ba99_2926),
            "empty input"
        );
        assert_eq!(
            RouteHash::of_bytes(b"customer-1"),
            RouteHash(0xadf9_2b53_7b08_cdda),
            "stored rows depend on these values never changing"
        );
    }

    #[test]
    fn top_bits_are_spread_evenly() {
        let mut counts = [0_u32; 16];
        for customer in 0_u32..4096 {
            let hash = RouteHash::of_bytes(customer.to_string().as_bytes());
            counts[(hash.0 >> 60) as usize] += 1;
        }
        // 256 expected per bucket; a broken finalizer leaves some empty or crowded
        assert!(
            counts.iter().all(|&count| (150..350).contains(&count)),
            "every bucket of the top four bits is near the 256 expected: {counts:?}"
        );
    }
}
