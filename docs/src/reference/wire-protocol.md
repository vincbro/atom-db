# Wire protocol

The router and a client talk with nine messages. They are defined in `atom_core::wire`, which writes and reads the bytes itself: there is no serialization library, so this page is the whole format.

## Frames

A message travels as one **frame**:

```text
+----------------+---------+------------------------+
| length (u32)   | tag (u8)| fields                 |
+----------------+---------+------------------------+
  4 bytes          1 byte    depends on the tag
```

- All integers are **big-endian** and fixed width.
- `length` counts the tag and the fields, not itself.
- A frame is at most **16 MiB** (`MAX_FRAME_LEN`). A larger length is refused before anything waits for it.
- The same message always gives the same bytes, so two frames are equal when their bytes are.

For example, a `Renew` is five bytes, `00 00 00 01 03`, and a `Hello` for version 1 is thirteen: `00 00 00 09 01 00 00 00 00 00 00 00 01`.

## Messages

| Tag | Message | Sent by | Fields |
| --- | --- | --- | --- |
| 1 | `Hello` | client | `version` (u64) |
| 2 | `Schema` | router | `ttl_ms` (u32), a [schema](#the-schema) |
| 3 | `Renew` | client | none (the router answers `Current`) |
| 4 | `Ack` | client | `version` (u64) |
| 5 | `Lock` | router | `lock id` (u64), `first cell` (u32), `last cell` (u32), `reason` (u8), `timeout_ms` (u32) |
| 6 | `LockConfirm` | client | `lock id` (u64) |
| 7 | `Unlock` | router | `lock id` (u64), `ttl_ms` (u32), a [schema](#the-schema) |
| 8 | `Check` | client | `version` (u64) |
| 9 | `Current` | router | none |
| 10 | `Released` | client | `lock id` (u64), `held` (u32) |

- **`Hello`** is the first message of a **push** connection. The client says which version it holds, is registered to be pushed every later schema, and gets a `Schema` only if it is behind.
- **`Check`** is the pull model's version check. The client says which version it holds and is **not registered for pushes**. The router answers with a `Schema` if the client is behind and `Current` if it is not, so a check is always answered.
- **`Current`** is the answer to a `Check` from a client that is up to date. It is the same five bytes for every client, `00 00 00 01 09`.
- **`Schema`** carries a new lease (`ttl_ms`) with the routing table. Any schema refreshes the client's lease.
- **`Renew`** is the heartbeat that renews the lease without sending a schema. The router answers `Current`, so the client knows the router is alive.
- **`Ack`** says the client has installed a version.
- **`Lock`** asks the client to hold writes to the cells `first` to `last` for at most `timeout_ms` milliseconds. `reason` is `0` for a move and `1` for a split.
- **`LockConfirm`** says the client holds the lock and has no write in flight in its area.
- **`Unlock`** releases lock `lock id` and carries the schema that replaces the old one. A client installs it only if it is strictly newer, but it **always releases that lock and always acks**, so a repeated or reordered `Unlock` is harmless and the move can still finish.
- **`Released`** says the client let go of the lock at its unlock and how many writes had waited for it. It is sent ahead of the unlock's `Ack` and only feeds the move's report.

## The schema

A schema is sent whole:

| Field | Type |
| --- | --- |
| version | u64 |
| lock bits | u8 |
| route count | u32 |
| each route | first hash (u64), last hash (u64), database id (u32) |
| override count | u32 |
| each override | hash (u64), database id (u32), **sorted by hash** so the bytes are always the same |
| database count | u32 |
| each database | present flag (u8, `0` or `1`), then if present: name and URL, each a length (u32) and UTF-8 bytes |

A removed database is a database entry with the flag `0`: the hole keeps every id where it was.

## Reading frames

`Message::decode(buf)` reads the frame at the start of `buf` and answers one of three things:

| Answer | Meaning | What to do |
| --- | --- | --- |
| `Ok(Some((message, used)))` | A whole message, taking `used` bytes. | Handle it and drop `used` bytes from the buffer. |
| `Ok(None)` | The frame is not all here yet. | Read more bytes. |
| `Err(error)` | The bytes can never be a message. | Drop the connection. |

```rust,ignore
use atom_core::Message;

// What a reader does with a socket: add the bytes that came, take the messages that are whole.
fn drain(buffer: &mut Vec<u8>) -> Result<Vec<Message>, atom_core::wire::Error> {
    let mut messages = Vec::new();
    while let Some((message, used)) = Message::decode(buffer)? {
        messages.push(message);
        buffer.drain(..used);
    }
    Ok(messages)
}
```

To send, `Message::extend_frame(&mut out)` appends the frame to a buffer, after what is already there, and leaves the buffer as it was on an error.

## What the decoder refuses

The decoder reads what a peer sends, so every input gives a message, "not all here yet", or an error, and **it never panics**. It refuses:

- a frame over 16 MiB, an empty frame, an unknown tag and bytes left after the message;
- a text that is not valid UTF-8, a lock reason or present flag that is not `0` or `1`, and a lock area that ends before it starts;
- an override given twice;
- a count that promises more entries than the bytes left can hold, **before** anything is allocated for it, so a four-byte lie cannot ask for gigabytes;
- a schema that breaks the [rules](../concepts/routing-schema.md#the-rules). A received schema is rebuilt with `Schema::new`, so it is checked exactly as one read from a store.

Property tests feed the decoder random and damaged frames, and require that whatever it accepts encodes and decodes again to the same bytes.

## A schema on its own

A store keeps schemas in the same bytes. `wire::encode_schema` and `wire::decode_schema` read and write a schema without a frame; the decoder refuses anything left after it.
