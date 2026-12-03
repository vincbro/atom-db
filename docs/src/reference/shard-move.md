# The shard move

A move takes a range of the hash space from one database to another while clients keep writing. `atom_router::Mover` runs it against a [`Server`](router.md) and the data behind it.

## The steps

1. **Journal and copy.** `begin_move` stores the move as `Copying`. The rows of the range are read from the source and written to the target while writes go on.
2. **Lock.** The server sends `Lock` to every client registered for pushes. Each [holds the area and confirms](client.md#range-locks-and-the-write-guard) once no write of its own is in flight there. The move waits for every confirmation, and gives up (and aborts) if one does not come in `confirm_within`.
3. **Compare.** With writes held, the source and the target are compared with a [checksum tree](#the-checksum-tree). Both sides are read at the same time. If they differ, the rows that differ are copied or deleted on the target and both sides are read and compared again. If they still differ, or the comparison has outlasted the lock timeout, the move aborts and nothing has moved.
4. **Unlock.** The router stores the new schema, which points the range at the target, journals `UnlockSent` and sends `Unlock` with that schema to every client. Each installs it first and releases the lock second, so a write that waited lands on the target. The move waits for every ack, and if one does not come in `ack_within` it keeps the rows on the source and reports an error.
5. **Prune.** The range is deleted from the source, except rows added or changed since the comparison, and the move is journaled `Done`.

The range asked for is rounded outward to whole lock cells, and the source must own all of it with no override inside. Repeated convergence rounds before the lock, which would shorten the lock further, are not built (the plan's cut line): one comparison happens under the lock.

A move that fails before the `Unlock` is sent is aborted: the source is left as it was and the copy is removed from the target. A failure after it (an ack that does not come, or a prune that fails) is returned as it is and cleans up nothing, because the routing already names the target and its copy is then the only complete one. Clients that were asked to lock let go by themselves when `lock_timeout_ms` is up.

## What a move reports

`Mover::split` returns a `Report` with the time of each step: `copy`, `confirm`, `compare`, `locked` (from `Lock` sent to `Unlock` sent, which is how long writes to the range waited), `acked` and `prune`, the rows copied and corrected, `wrong_shard_writes` and `held_writes`. These fill the `move` figures of the essay.

## The data behind it

The rows live behind the `Data` trait: `rows`, `copy` and `delete`, each async. `MemoryData` keeps them in memory and is what the in-process tests use. `PgData` is the [PostgreSQL implementation](#on-postgresql).

## The checksum tree

`atom_core::checksum::Tree` holds the checksums of the rows of a hash range in `2^depth` equal buckets. A row goes to the bucket its **hash value** falls in, not to a bucket by position among the rows, so a row that exists on one side only changes the bucket it belongs to and no other. A bucket's sum is the wrapping sum of its rows' fingerprints, which mix the hash, the key and a digest of the data, and a node above is the sum of its two children. Comparing two trees walks down only through nodes that differ and gives the ranges of the differing buckets. The mover only uses whether there are any: the rows to repair come from `diff_rows` over all the rows it read.

## The safety check

The test `crates/atom-db/tests/shard_move.rs` runs a whole move over TCP with three push clients and four writers going the whole time, then checks the criterion of every run: no row is lost, no row appeared from nowhere, every row sits on the database the final routing names for it, and the source holds nothing of the moved range. Removing the comparison step, or releasing the lock before the schema is installed, makes it fail. Further tests in the same file cover a row written during the copy (corrected under the lock), a failed prune and a missing ack (the target keeps its rows), a range the source does not own, and a target that cannot be made equal (aborted).

## On PostgreSQL

`PgData` in `atom-api` is the `Data` for the API's tables. A row is named by its hash and a key made of its table (top byte) and id, and its digest is `hashtextextended` over every column, so a customer's rows in `customers`, `vehicles` and `parking_sessions` all move together. `copy` reads the rows from the source and upserts them into the target, in chunks, and moves the target's `parking_session_ids` sequence past the highest copied id so that sessions the target creates later cannot reuse one. Hash ranges are matched against the signed `route_hash` column in at most two ranges, split where the column changes sign.

The router process starts a move when it is given `--admin ADDR` and a spare database (`--spare NAME=URL`, which owns no hash yet). A line `split FIRST LAST SOURCE TARGET` on the admin address runs the move and answers with the report in one line, `ok copied=… corrected=… wrong_shard_writes=… held_writes=… copy_us=… confirm_us=… compare_us=… locked_us=… acked_us=… prune_us=…`. `wrong_shard_writes` counts the rows of the range that were added, changed or removed on the source after the comparison under the lock; added and changed rows are left on the source instead of being pruned. A move whose comparison outlasts the lock timeout is aborted, since the clients may have let go. `held_writes` is how many writes waited at the lock, summed over the clients that acked the unlock. With the compose files that is `just move FIRST LAST 0 1` after starting the `move` profile (`db-b`). The tests `a_range_moves_between_real_databases` and `a_write_waits_for_a_range_lock_and_a_read_does_not` in `crates/atom-api/tests/api.rs` run against a real PostgreSQL (`just test-db`).
