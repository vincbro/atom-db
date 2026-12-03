//! The messages between the router and a client, and the bytes they travel as.
//!
//! A message is one frame: a `u32` length, then a one-byte tag and the fields of
//! that message. Integers are big-endian and fixed width. The same message always
//! gives the same bytes, so two frames are equal when their bytes are.

use std::{cmp::Ordering, collections::HashMap, str};

use crate::{
    database::{Database, DatabaseId},
    hash::RouteHash,
    lock::{Area, Cell, Lock, LockId, Reason},
    schema::{Route, Schema},
    selector::Range,
    version::Version,
};

mod error;
#[cfg(test)]
mod fuzz;
pub use error::{Error, Result};

/// The most bytes one frame may hold, so a bad length cannot make a reader wait
/// for, or allocate, gigabytes.
pub const MAX_FRAME_LEN: u32 = 16 << 20;

const PREFIX_LEN: usize = 4;

const TAG_HELLO: u8 = 1;
const TAG_SCHEMA: u8 = 2;
const TAG_RENEW: u8 = 3;
const TAG_ACK: u8 = 4;
const TAG_LOCK: u8 = 5;
const TAG_LOCK_CONFIRM: u8 = 6;
const TAG_UNLOCK: u8 = 7;
const TAG_CHECK: u8 = 8;
const TAG_CURRENT: u8 = 9;
const TAG_RELEASED: u8 = 10;

const REASON_MOVE: u8 = 0;
const REASON_SPLIT: u8 = 1;

// The bytes of one route (two hashes and a database) and of one override (a hash
// and a database), and the least a database entry takes (its present flag). A
// count that promises more entries than the bytes left can hold is refused
// before anything is allocated for it.
const ROUTE_LEN: usize = 20;
const OVERRIDE_LEN: usize = 12;
const DATABASE_MIN_LEN: usize = 1;

/// What the router and a client say to each other.
#[derive(Clone, Debug)]
pub enum Message {
    /// A client connects and states the routing version it holds.
    Hello { version: Version },
    /// The router sends a schema and a new lease of `ttl_ms` milliseconds.
    Schema { ttl_ms: u32, schema: Schema },
    /// A client asks for its lease to be renewed. The router answers `Current`.
    Renew,
    /// A client has installed `version`.
    Ack { version: Version },
    /// The router asks a client to hold writes to the lock's area for at most
    /// `timeout_ms` milliseconds.
    Lock { lock: Lock, timeout_ms: u32 },
    /// A client holds the lock and has no write in flight in its area.
    LockConfirm { id: LockId },
    /// The router releases lock `id` and sends the schema that replaces the old one.
    Unlock {
        id: LockId,
        ttl_ms: u32,
        schema: Schema,
    },
    /// A client holding `version` asks whether it is current, without being
    /// registered for pushes. The answer is a `Schema` if it is behind, and
    /// `Current` if it is not.
    Check { version: Version },
    /// The answer to a `Check` from a client that is not behind.
    Current,
    /// A client let go of lock `id` at its unlock, and `held` writes had waited
    /// for it. Sent ahead of the unlock's `Ack`.
    Released { id: LockId, held: u32 },
}

impl Message {
    /// Appends this message as one frame to `out`, after what is there. On an
    /// error `out` is left as it was.
    pub fn extend_frame(&self, out: &mut Vec<u8>) -> Result<()> {
        let start = out.len();
        out.extend_from_slice(&[0; PREFIX_LEN]);
        let len = self
            .put_body(out)
            .and_then(|()| frame_len(out.len() - start - PREFIX_LEN));
        let Ok(len) = len else {
            out.truncate(start);
            return len.map(drop);
        };
        // the prefix was written above, so it is there to be filled in
        if let Some(prefix) = out
            .get_mut(start..)
            .and_then(|frame| frame.first_chunk_mut::<PREFIX_LEN>())
        {
            *prefix = len.to_be_bytes();
        }
        Ok(())
    }

    /// Reads the frame at the start of `buf`: the message and how many bytes the
    /// frame took. `None` means the frame is not all here yet, so wait for more
    /// bytes. An error means the bytes are not a valid message, and the
    /// connection that sent them should be dropped.
    pub fn decode(buf: &[u8]) -> Result<Option<(Self, usize)>> {
        let Some((prefix, rest)) = buf.split_first_chunk::<PREFIX_LEN>() else {
            return Ok(None);
        };
        let len = u32::from_be_bytes(*prefix);
        if len > MAX_FRAME_LEN {
            return Err(Error::FrameTooLong(len));
        }
        let len = to_index(len)?;
        let Some(body) = rest.get(..len) else {
            return Ok(None);
        };
        Ok(Some((Self::decode_body(body)?, PREFIX_LEN + len)))
    }

    fn put_body(&self, out: &mut Vec<u8>) -> Result<()> {
        match self {
            Self::Hello { version } => {
                out.push(TAG_HELLO);
                put_u64(out, version.0);
            }
            Self::Schema { ttl_ms, schema } => {
                out.push(TAG_SCHEMA);
                put_u32(out, *ttl_ms);
                put_schema(out, schema)?;
            }
            Self::Renew => out.push(TAG_RENEW),
            Self::Ack { version } => {
                out.push(TAG_ACK);
                put_u64(out, version.0);
            }
            Self::Lock { lock, timeout_ms } => {
                out.push(TAG_LOCK);
                put_lock(out, *lock);
                put_u32(out, *timeout_ms);
            }
            Self::LockConfirm { id } => {
                out.push(TAG_LOCK_CONFIRM);
                put_u64(out, id.0);
            }
            Self::Unlock { id, ttl_ms, schema } => {
                out.push(TAG_UNLOCK);
                put_u64(out, id.0);
                put_u32(out, *ttl_ms);
                put_schema(out, schema)?;
            }
            Self::Check { version } => {
                out.push(TAG_CHECK);
                put_u64(out, version.0);
            }
            Self::Current => out.push(TAG_CURRENT),
            Self::Released { id, held } => {
                out.push(TAG_RELEASED);
                put_u64(out, id.0);
                put_u32(out, *held);
            }
        }
        Ok(())
    }

    fn decode_body(body: &[u8]) -> Result<Self> {
        let mut reader = Reader { bytes: body };
        let message = match reader.read_u8()? {
            TAG_HELLO => Self::Hello {
                version: Version(reader.read_u64()?),
            },
            TAG_SCHEMA => Self::Schema {
                ttl_ms: reader.read_u32()?,
                schema: reader.read_schema()?,
            },
            TAG_RENEW => Self::Renew,
            TAG_ACK => Self::Ack {
                version: Version(reader.read_u64()?),
            },
            TAG_LOCK => Self::Lock {
                lock: reader.read_lock()?,
                timeout_ms: reader.read_u32()?,
            },
            TAG_LOCK_CONFIRM => Self::LockConfirm {
                id: LockId(reader.read_u64()?),
            },
            TAG_UNLOCK => Self::Unlock {
                id: LockId(reader.read_u64()?),
                ttl_ms: reader.read_u32()?,
                schema: reader.read_schema()?,
            },
            TAG_CHECK => Self::Check {
                version: Version(reader.read_u64()?),
            },
            TAG_CURRENT => Self::Current,
            TAG_RELEASED => Self::Released {
                id: LockId(reader.read_u64()?),
                held: reader.read_u32()?,
            },
            tag => return Err(Error::UnknownTag(tag)),
        };
        match reader.bytes.len() {
            0 => Ok(message),
            left => Err(Error::TrailingBytes(left)),
        }
    }
}

/// The bytes of a schema alone, as it is inside a [`Message::Schema`], for a
/// store that keeps every version.
pub fn encode_schema(schema: &Schema) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    put_schema(&mut out, schema)?;
    Ok(out)
}

/// The schema in `bytes`, which must hold nothing else. It is refused by the same
/// rules as a schema that arrives in a message.
pub fn decode_schema(bytes: &[u8]) -> Result<Schema> {
    let mut reader = Reader { bytes };
    let schema = reader.read_schema()?;
    match reader.bytes.len() {
        0 => Ok(schema),
        left => Err(Error::TrailingBytes(left)),
    }
}

fn frame_len(len: usize) -> Result<u32> {
    let len = u32::try_from(len).map_err(|_| Error::TooLarge(len))?;
    if len > MAX_FRAME_LEN {
        return Err(Error::FrameTooLong(len));
    }
    Ok(len)
}

fn to_u32(value: usize) -> Result<u32> {
    u32::try_from(value).map_err(|_| Error::TooLarge(value))
}

fn to_index(value: u32) -> Result<usize> {
    usize::try_from(value).map_err(|_| Error::NotAnIndex(value))
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn put_database_id(out: &mut Vec<u8>, database: DatabaseId) -> Result<()> {
    put_u32(out, to_u32(database.0)?);
    Ok(())
}

fn put_text(out: &mut Vec<u8>, text: &str) -> Result<()> {
    put_u32(out, to_u32(text.len())?);
    out.extend_from_slice(text.as_bytes());
    Ok(())
}

fn put_lock(out: &mut Vec<u8>, lock: Lock) {
    put_u64(out, lock.id.0);
    put_u32(out, lock.area.first().0);
    put_u32(out, lock.area.last().0);
    out.push(match lock.reason {
        Reason::Move => REASON_MOVE,
        Reason::Split => REASON_SPLIT,
    });
}

fn put_schema(out: &mut Vec<u8>, schema: &Schema) -> Result<()> {
    put_u64(out, schema.version().0);
    out.push(schema.lock_bits());
    put_u32(out, to_u32(schema.routes().len())?);
    for route in schema.routes() {
        put_u64(out, route.range.first.0);
        put_u64(out, route.range.last.0);
        put_database_id(out, route.database)?;
    }
    // sorted, so the same schema always gives the same bytes
    let mut overrides: Vec<_> = schema.overrides().iter().collect();
    overrides.sort_by_key(|(hash, _)| **hash);
    put_u32(out, to_u32(overrides.len())?);
    for (hash, database) in overrides {
        put_u64(out, hash.0);
        put_database_id(out, *database)?;
    }
    put_u32(out, to_u32(schema.databases().len())?);
    for database in schema.databases() {
        put_database(out, database.as_ref())?;
    }
    Ok(())
}

fn put_database(out: &mut Vec<u8>, database: Option<&Database>) -> Result<()> {
    let Some(database) = database else {
        out.push(0);
        return Ok(());
    };
    out.push(1);
    put_text(out, &database.name)?;
    put_text(out, &database.url)
}

/// The bytes of a frame that are not read yet.
struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let (head, tail) = self.bytes.split_at_checked(len).ok_or(Error::Truncated)?;
        self.bytes = tail;
        Ok(head)
    }

    fn take_array<const N: usize>(&mut self) -> Result<[u8; N]> {
        <[u8; N]>::try_from(self.take(N)?).map_err(|_| Error::Truncated)
    }

    fn read_u8(&mut self) -> Result<u8> {
        Ok(u8::from_be_bytes(self.take_array()?))
    }

    fn read_u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take_array()?))
    }

    fn read_u64(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(self.take_array()?))
    }

    fn read_database_id(&mut self) -> Result<DatabaseId> {
        Ok(DatabaseId(to_index(self.read_u32()?)?))
    }

    /// A number of entries of at least `entry_len` bytes each, refused when the
    /// bytes left cannot hold them.
    fn read_count(&mut self, entry_len: usize) -> Result<usize> {
        let count = self.read_u32()?;
        let needed = to_index(count)?.checked_mul(entry_len);
        match needed {
            Some(needed) if needed <= self.bytes.len() => to_index(count),
            _ => Err(Error::ImplausibleCount(count)),
        }
    }

    fn read_text(&mut self) -> Result<Box<str>> {
        let len = to_index(self.read_u32()?)?;
        let text = str::from_utf8(self.take(len)?).map_err(|_| Error::InvalidUtf8)?;
        Ok(text.into())
    }

    fn read_lock(&mut self) -> Result<Lock> {
        let id = LockId(self.read_u64()?);
        let first = Cell(self.read_u32()?);
        let last = Cell(self.read_u32()?);
        let reason = match self.read_u8()? {
            REASON_MOVE => Reason::Move,
            REASON_SPLIT => Reason::Split,
            other => return Err(Error::InvalidReason(other)),
        };
        let area = match first.cmp(&last) {
            Ordering::Equal => Area::Cell(first),
            Ordering::Less => Area::Cells { first, last },
            Ordering::Greater => return Err(Error::InvalidArea),
        };
        Ok(Lock { id, area, reason })
    }

    fn read_route(&mut self) -> Result<Route> {
        let first = RouteHash(self.read_u64()?);
        let last = RouteHash(self.read_u64()?);
        Ok(Route {
            range: Range { first, last },
            database: self.read_database_id()?,
        })
    }

    fn read_database(&mut self) -> Result<Option<Database>> {
        match self.read_u8()? {
            0 => Ok(None),
            1 => Ok(Some(Database {
                name: self.read_text()?,
                url: self.read_text()?,
            })),
            other => Err(Error::InvalidPresent(other)),
        }
    }

    /// Rebuilds the schema through [`Schema::new`], so a corrupt one is refused
    /// by the same rules as one read from the store.
    fn read_schema(&mut self) -> Result<Schema> {
        let version = Version(self.read_u64()?);
        let lock_bits = self.read_u8()?;
        let route_count = self.read_count(ROUTE_LEN)?;
        let mut routes = Vec::with_capacity(route_count);
        for _ in 0..route_count {
            routes.push(self.read_route()?);
        }
        let override_count = self.read_count(OVERRIDE_LEN)?;
        let mut overrides = HashMap::with_capacity(override_count);
        for _ in 0..override_count {
            let hash = RouteHash(self.read_u64()?);
            let database = self.read_database_id()?;
            if overrides.insert(hash, database).is_some() {
                return Err(Error::DuplicateOverride(hash.0));
            }
        }
        let database_count = self.read_count(DATABASE_MIN_LEN)?;
        let mut databases = Vec::with_capacity(database_count);
        for _ in 0..database_count {
            databases.push(self.read_database()?);
        }
        Ok(Schema::new(
            version,
            lock_bits,
            routes.into(),
            overrides,
            databases.into(),
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn database(name: &str) -> Database {
        Database {
            name: name.into(),
            url: format!("postgres://{name}").into(),
        }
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

    /// Two databases with a removed one between them, split at the middle, one override.
    fn schema() -> Schema {
        let middle = 1_u64 << 63;
        Schema::new(
            Version(7),
            10,
            Box::from([route(0, middle - 1, 0), route(middle, u64::MAX, 2)]),
            HashMap::from([(RouteHash(42), DatabaseId(2))]),
            Box::from([Some(database("a")), None, Some(database("c"))]),
        )
        .expect("two routes over everything and registered databases are valid")
    }

    fn lock() -> Lock {
        Lock {
            id: LockId(9),
            area: Area::Cells {
                first: Cell(2),
                last: Cell(5),
            },
            reason: Reason::Split,
        }
    }

    pub(super) fn messages() -> Vec<Message> {
        vec![
            Message::Hello {
                version: Version(3),
            },
            Message::Schema {
                ttl_ms: 5_000,
                schema: schema(),
            },
            Message::Renew,
            Message::Ack {
                version: Version(u64::MAX),
            },
            Message::Lock {
                lock: lock(),
                timeout_ms: 30_000,
            },
            Message::LockConfirm { id: LockId(9) },
            Message::Unlock {
                id: LockId(9),
                ttl_ms: 5_000,
                schema: schema(),
            },
            Message::Check {
                version: Version(4),
            },
            Message::Current,
            Message::Released {
                id: LockId(9),
                held: 17,
            },
        ]
    }

    pub(super) fn frame(message: &Message) -> Vec<u8> {
        let mut out = Vec::new();
        message
            .extend_frame(&mut out)
            .expect("a small message encodes");
        out
    }

    #[test]
    fn every_message_survives_a_round_trip() {
        for message in messages() {
            let bytes = frame(&message);
            let (decoded, used) = Message::decode(&bytes)
                .expect("the bytes are a message")
                .expect("the frame is whole");
            assert_eq!(used, bytes.len(), "the frame is all used");
            assert_eq!(
                frame(&decoded),
                bytes,
                "{message:?} gives the same bytes again"
            );
        }
    }

    #[test]
    fn a_decoded_schema_is_the_schema_that_was_sent() {
        let bytes = frame(&Message::Schema {
            ttl_ms: 1,
            schema: schema(),
        });
        let Ok(Some((
            Message::Schema {
                ttl_ms,
                schema: got,
            },
            _,
        ))) = Message::decode(&bytes)
        else {
            panic!("a schema message decodes to a schema message");
        };
        assert_eq!(ttl_ms, 1, "the lease");
        assert_eq!(got.version(), Version(7), "the version");
        assert_eq!(got.lookup(RouteHash(42)), DatabaseId(2), "the override");
        assert_eq!(got.lookup(RouteHash(0)), DatabaseId(0), "the lower route");
        assert_eq!(got.databases().len(), 3, "the hole is kept so ids stay put");
        assert!(
            got.databases()[1].is_none(),
            "the removed database is still removed"
        );
    }

    #[test]
    fn the_same_schema_always_gives_the_same_bytes() {
        let overrides: HashMap<_, _> = (0..64).map(|n| (RouteHash(n * 7), DatabaseId(0))).collect();
        let schema = Schema::new(
            Version(1),
            4,
            Box::from([route(0, u64::MAX, 0)]),
            overrides,
            Box::from([Some(database("a"))]),
        )
        .expect("valid");
        let message = Message::Schema { ttl_ms: 1, schema };
        assert_eq!(
            frame(&message),
            frame(&message.clone()),
            "hash map order does not leak"
        );
    }

    #[test]
    fn an_incomplete_frame_asks_for_more_bytes() {
        let bytes = frame(&messages()[1]);
        for cut in 0..bytes.len() {
            assert!(
                matches!(Message::decode(&bytes[..cut]), Ok(None)),
                "{cut} of {} bytes is not a whole frame",
                bytes.len()
            );
        }
    }

    #[test]
    fn two_frames_in_one_buffer_decode_one_at_a_time() {
        let mut bytes = frame(&Message::Renew);
        bytes.extend(frame(&Message::Hello {
            version: Version(1),
        }));
        let (first, used) = Message::decode(&bytes).unwrap().unwrap();
        assert!(
            matches!(first, Message::Renew),
            "the first frame comes first"
        );
        let (second, _) = Message::decode(&bytes[used..]).unwrap().unwrap();
        assert!(matches!(second, Message::Hello { .. }), "then the second");
    }

    #[test]
    fn a_stored_schema_comes_back_and_nothing_else_does() {
        let bytes = encode_schema(&schema()).expect("a small schema encodes");
        let got = decode_schema(&bytes).expect("the bytes are a schema");
        assert_eq!(got.version(), Version(7), "the version");
        let mut longer = bytes;
        longer.push(0);
        assert!(
            matches!(decode_schema(&longer), Err(Error::TrailingBytes(1))),
            "a byte after the schema is refused"
        );
    }

    #[test]
    fn an_unknown_tag_is_refused() {
        let result = Message::decode(&[0, 0, 0, 1, 99]);
        assert!(
            matches!(result, Err(Error::UnknownTag(99))),
            "got {result:?}"
        );
    }

    #[test]
    fn an_empty_frame_is_refused() {
        let result = Message::decode(&[0, 0, 0, 0]);
        assert!(matches!(result, Err(Error::Truncated)), "got {result:?}");
    }

    #[test]
    fn bytes_after_the_message_are_refused() {
        // a Renew with one byte too many in its frame
        let result = Message::decode(&[0, 0, 0, 2, TAG_RENEW, 0]);
        assert!(
            matches!(result, Err(Error::TrailingBytes(1))),
            "got {result:?}"
        );
    }

    #[test]
    fn a_frame_over_the_limit_is_refused_before_it_is_waited_for() {
        let over = (MAX_FRAME_LEN + 1).to_be_bytes();
        let result = Message::decode(&over);
        assert!(
            matches!(result, Err(Error::FrameTooLong(_))),
            "got {result:?}"
        );
    }

    #[test]
    fn a_count_the_bytes_cannot_hold_is_refused_without_allocating_it() {
        // a Schema whose route count is u32::MAX and which then ends
        let mut body = vec![TAG_SCHEMA];
        body.extend(0_u32.to_be_bytes());
        body.extend(1_u64.to_be_bytes());
        body.push(4);
        body.extend(u32::MAX.to_be_bytes());
        let mut bytes = u32::try_from(body.len()).unwrap().to_be_bytes().to_vec();
        bytes.extend(body);
        let result = Message::decode(&bytes);
        assert!(
            matches!(result, Err(Error::ImplausibleCount(u32::MAX))),
            "got {result:?}"
        );
    }

    #[test]
    fn a_lock_whose_area_ends_before_it_starts_is_refused() {
        let mut bytes = frame(&Message::Lock {
            lock: lock(),
            timeout_ms: 1,
        });
        // swap the first and last cell: the id is 8 bytes after the prefix and the tag
        let cells = PREFIX_LEN + 1 + 8;
        let (first, last) = (
            bytes[cells..cells + 4].to_vec(),
            bytes[cells + 4..cells + 8].to_vec(),
        );
        bytes[cells..cells + 4].copy_from_slice(&last);
        bytes[cells + 4..cells + 8].copy_from_slice(&first);
        let result = Message::decode(&bytes);
        assert!(matches!(result, Err(Error::InvalidArea)), "got {result:?}");
    }

    #[test]
    fn a_corrupt_schema_is_refused_by_the_schema_rules() {
        // a schema with a gap between its routes, which `Schema::new` refuses
        let mut body = vec![TAG_SCHEMA];
        body.extend(0_u32.to_be_bytes());
        body.extend(1_u64.to_be_bytes());
        body.push(4);
        body.extend(2_u32.to_be_bytes());
        for (first, last, database) in [(0_u64, 9_u64, 0_u32), (20, u64::MAX, 1)] {
            body.extend(first.to_be_bytes());
            body.extend(last.to_be_bytes());
            body.extend(database.to_be_bytes());
        }
        body.extend(0_u32.to_be_bytes());
        body.extend(2_u32.to_be_bytes());
        for name in ["a", "b"] {
            body.push(1);
            for text in [name, "url"] {
                body.extend(u32::try_from(text.len()).unwrap().to_be_bytes());
                body.extend(text.as_bytes());
            }
        }
        let mut bytes = u32::try_from(body.len()).unwrap().to_be_bytes().to_vec();
        bytes.extend(body);
        let result = Message::decode(&bytes);
        assert!(matches!(result, Err(Error::Schema(_))), "got {result:?}");
    }

    #[test]
    fn a_failed_encode_leaves_the_buffer_alone() {
        let too_long = "x".repeat(usize::try_from(MAX_FRAME_LEN).unwrap());
        let schema = Schema::new(
            Version(1),
            4,
            Box::from([route(0, u64::MAX, 0)]),
            HashMap::new(),
            Box::from([Some(Database {
                name: too_long.into(),
                url: "u".into(),
            })]),
        )
        .expect("valid");
        let mut out = vec![1, 2, 3];
        let result = Message::Schema { ttl_ms: 1, schema }.extend_frame(&mut out);
        assert!(
            matches!(result, Err(Error::FrameTooLong(_))),
            "got {result:?}"
        );
        assert_eq!(out, [1, 2, 3], "nothing was appended");
    }
}
