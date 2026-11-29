//! Messages as a connection delivers them: in pieces, and back to back.

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use atom_core::{
        Area, Cell, Database, DatabaseId, Lock, LockId, Message, Range, Reason, Route, RouteHash,
        Schema, Version,
    };

    fn schema() -> Schema {
        Schema::new(
            Version(3),
            6,
            Box::from([Route {
                range: Range {
                    first: RouteHash(0),
                    last: RouteHash(u64::MAX),
                },
                database: DatabaseId(0),
            }]),
            HashMap::from([(RouteHash(7), DatabaseId(0))]),
            Box::from([Some(Database {
                name: "a".into(),
                url: "postgres://a".into(),
            })]),
        )
        .expect("one route over everything is valid")
    }

    /// What a reader does with a socket: add the bytes that came, take the messages that are whole.
    fn drain(buffer: &mut Vec<u8>) -> Vec<Message> {
        let mut messages = Vec::new();
        while let Some((message, used)) = Message::decode(buffer).expect("the bytes are messages") {
            messages.push(message);
            buffer.drain(..used);
        }
        messages
    }

    #[test]
    fn messages_that_arrive_one_byte_at_a_time_come_out_whole_and_in_order() {
        let sent = [
            Message::Hello {
                version: Version(1),
            },
            Message::Schema {
                ttl_ms: 5_000,
                schema: schema(),
            },
            Message::Lock {
                lock: Lock {
                    id: LockId(1),
                    area: Area::Cells {
                        first: Cell(2),
                        last: Cell(9),
                    },
                    reason: Reason::Move,
                },
                timeout_ms: 30_000,
            },
            Message::Renew,
        ];
        let mut wire = Vec::new();
        for message in &sent {
            message.extend_frame(&mut wire).unwrap();
        }

        let mut buffer = Vec::new();
        let mut received = Vec::new();
        for byte in wire {
            buffer.push(byte);
            received.extend(drain(&mut buffer));
        }

        assert!(buffer.is_empty(), "nothing is left over");
        let kinds: Vec<_> = received
            .iter()
            .map(|message| matches!(message, Message::Hello { .. }))
            .collect();
        assert_eq!(received.len(), 4, "every message arrived once");
        assert_eq!(
            kinds,
            [true, false, false, false],
            "in the order they were sent"
        );
        let Message::Schema { schema, .. } = &received[1] else {
            panic!("the second message is the schema");
        };
        assert_eq!(
            schema.lookup(RouteHash(7)),
            DatabaseId(0),
            "and the schema works"
        );
    }
}
