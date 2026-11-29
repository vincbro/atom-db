//! Random and damaged bytes into the decoder.
//!
//! The decoder reads what a peer sends, so it must answer every input with a
//! message or an error and never panic, and what it accepts must be a message
//! that can be sent again.

use proptest::{collection, option, prelude::*, sample, test_runner::TestCaseError};

use super::{
    Message,
    tests::{frame, messages},
};

/// Every message of the protocol, with some of its bytes changed or cut off.
fn damaged_frame() -> impl Strategy<Value = Vec<u8>> {
    let valid: Vec<Vec<u8>> = messages().iter().map(frame).collect();
    (
        sample::select(valid),
        collection::vec((any::<sample::Index>(), any::<u8>()), 0..4),
        option::of(any::<sample::Index>()),
    )
        .prop_map(|(mut bytes, changes, cut)| {
            for (index, value) in changes {
                let at = index.index(bytes.len());
                bytes[at] = value;
            }
            if let Some(cut) = cut {
                bytes.truncate(cut.index(bytes.len() + 1));
            }
            bytes
        })
}

/// What the decoder accepted must encode and decode again to the same bytes.
fn assert_sendable_again(bytes: &[u8]) -> Result<(), TestCaseError> {
    let Ok(Some((message, used))) = Message::decode(bytes) else {
        return Ok(());
    };
    prop_assert!(used <= bytes.len(), "the frame is inside the buffer");
    let first = frame(&message);
    let Ok(Some((again, _))) = Message::decode(&first) else {
        return Err(TestCaseError::fail("an encoded message decodes"));
    };
    prop_assert_eq!(
        frame(&again),
        first,
        "accepted bytes settle on one encoding"
    );
    Ok(())
}

proptest! {
    #[test]
    fn arbitrary_bytes_never_panic(bytes in collection::vec(any::<u8>(), 0..512)) {
        assert_sendable_again(&bytes)?;
    }

    #[test]
    fn damaged_messages_never_panic(bytes in damaged_frame()) {
        assert_sendable_again(&bytes)?;
    }
}
