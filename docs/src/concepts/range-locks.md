# Range locks

Moving data from one database to another needs one short moment where nothing writes to the data being moved. Atom makes that moment as small as it can: only the part of the hash space being moved is locked, writes elsewhere keep running, and **reads are never blocked**.

## The grid

The hash space is cut into `2^lock_bits` equal **cells** (the schema's `lock_bits`, 1 to 16). A hash belongs to the cell given by its top `lock_bits` bits. A lock holds one cell or a run of cells, `first` to `last`, both included. A range is rounded **outward** to whole cells, so a lock may hold a little more than asked and never less. A single customer locks the cell its hash falls in, whether or not the customer is overridden.

A lock has an id, an area and a reason (`Move` or `Split`).

## The lock table

`LockTable` holds the locks that are held now. No two locks hold the same cell and no two share an id. A lock that would overlap is **refused, not queued**, since a queued lock would wait on data that is moving. Locks are **not part of the schema**: a lock has no version and a timeout undoes it, so installing a schema never has to rebuild the locks.

```rust,ignore
use atom_core::{Area, Cell, Lock, LockId, LockTable, Reason};

let mut table = LockTable::new();
table.acquire(Lock {
    id: LockId(1),
    area: Area::Cells { first: Cell(2), last: Cell(5) },
    reason: Reason::Split,
})?;

assert!(table.holder(Cell(3)).is_some());
assert!(table.holder(Cell(6)).is_none());
table.release(LockId(1))?;
```

## The handshake

The messages are in the [wire protocol](../reference/wire-protocol.md) and the router journals each step. A client that connects or reconnects while a move is locked is sent the lock again. A client whose connection drops is still waited for until its lease ends.

1. The router sends `Lock` with the area, the reason and a **timeout**.
2. Each client holds new writes to the area and waits for its in-flight writes there to finish, then answers `LockConfirm`.
3. The router does its work. Once every client has confirmed, the source is quiet for that area.
4. The router sends `Unlock` with the **new schema**. An unlock always carries a new schema, and it names the lock it releases.
5. If no `Unlock` arrives before the timeout, a client unlocks with the *old* schema and the move aborts.

A write counts itself as in flight for its cell **first** and checks whether the cell is held **second**, while a lock sets the held flag first and waits for the count to reach zero second, all with sequentially consistent ordering. Otherwise a write could slip past the drain. A write that was held looks its route up *again* after waking, so it lands on the new owner.

## A move's journal

The router writes down how far each move has come before it acts on the step: `Copying`, `Locked`, `UnlockSent`, `Done`, or `Aborted`. A move only goes forward. A restart aborts a move that had not sent its unlock, because the clients that held its lock have timed out; a move that had sent it stays until the orchestrator finishes it. See [the router](../reference/router.md).
