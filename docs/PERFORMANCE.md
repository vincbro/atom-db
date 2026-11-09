# Performance

> Imported from [vincbro/wend](https://github.com/vincbro/wend) and adapted to this project. The rules are unchanged; the examples still come from wend (an editor), so read `Editor`, `View` and `Buffer` as stand-ins for this project's types.

How this project keeps its hot paths fast. It sits next to [STYLE.md](STYLE.md) and works the same way: every rule has an ID (`P-…`), a reason and an *Enforced* line, and `review` means nothing automatic checks it.

The hot paths are the ones that run per request: the local routing lookup (customer override, then vshard array), the range-lock check on the write path, request handling in `atom-client`, and installing a new routing schema (an atomic pointer swap). The router's control-plane handling of renewals, acks and pushes counts too, since its cost per client is a measured result. Everything else (startup, shard moves, checksum-tree builds, the CLI) can allocate and copy freely.

Performance is also what the thesis measures, so P-MEASURE applies twice: the prototype's own overhead must stay low enough that the results show the architecture's cost.

The ideas come from the [Rust Performance Book](https://nnethercote.github.io/perf-book/). What is here is the part that fits this project, and the book stays the reference for the rest.

---

## Measure

### P-MEASURE: A speedup cites a benchmark

A change made for speed says what it measured. Run the benchmarks before and after and put the numbers in the commit body. Code that is harder to read because it is faster gets a comment with the measurement.

The same applies to anything the book suggests but there is no evidence for here: a different hasher, `SmallVec`, a different allocator, `target-cpu=native`. The default stays until a benchmark says otherwise.

*Why:* an unmeasured optimization is complexity with no proof. The book's own examples swing both ways: a faster hasher gave up to 6% in one place and 1 to 4% slowdowns in another.

*Enforced:* review.

---

## Allocation

### P-BOXED: Data that doesn't grow is a boxed slice

The default for owned data is `Box<[T]>`, `Box<str>`, `Box<Path>` or `Arc<str>`. It becomes a `Vec<T>`, `String` or `PathBuf` only when it has to grow.

*Why:* a `Vec` is three words and a boxed slice is two, so 24 bytes become 16 in every struct and enum that holds one. A boxed slice has no spare capacity that is never used, and it locks the API down: there is no `push` to misuse and the length can't change by accident.

Not covered by the rule: a collection that is reused on purpose to keep its capacity (the layout's slots, a frame's cells, `open_highlights`, a `FramePool`). Those are `Vec`s because growing and clearing them is their job.

Build a boxed slice directly, with `collect::<Box<[_]>>()` or `Box::from`. `Vec::into_boxed_slice` may reallocate to drop the extra capacity.

*Enforced:* review.

### P-NO-ALLOC-HOT: Hot paths allocate nothing after startup

A routed request, a lock check and a schema install allocate nothing on the lookup itself once the service has started (the HTTP and database layers excepted). Reused scratch space and pooled buffers exist for this.

*Why:* an allocation is a lock, a search for a free block and later a free, and it scatters the data the next frame reads. The book measured about 1% from removing ten allocations per million instructions in a compiler, and this project does the same work on every request.

*Enforced:* review and the benchmarks.

### P-BORROW: A hot function that returns existing data returns a borrow

If the data already lives somewhere, return `&[T]` or `&str`, and not a copy. A slice gives the caller more control than an iterator: it can index it, check its length, split it, and call `iter()` itself. Return an iterator only when the data is not contiguous or is computed as it goes.

When the result mixes stored and freshly made values, so no single slice holds it, return a small iterator enum over both, not a `Vec`. Keep the borrow short: if the caller needs `&mut self` while holding it, split what the callee touches into fields it can borrow separately (destructure `self`), and don't clone the data to get out of the conflict.

*Why:* nothing is allocated and nothing is copied, and the type says the caller doesn't own the data.

*Enforced:* review.

### P-OUT-BUFFER: A hot function that builds a collection fills a buffer it is given

When the result is new data and not something that already exists (otherwise see P-BORROW), instead of returning a new `Vec` or `String`, take `&mut Vec<T>` (or `&mut String`) from the caller. The function clears the buffer first and then writes its result into it. The caller owns the allocation and reuses it.

```rust
/// Replaces the contents of `rows` with the rows the view shows.
fn visible_rows(&self, rows: &mut Vec<Row>) {
    rows.clear();
    // ...
}
```

The function always clears, so no caller has to remember to and a stale result can never be mixed in. Clearing sets the length to 0 and keeps the capacity, which for the `Copy` types this project uses costs nothing. The doc comment says "Replaces the contents of" so the caller knows what they lose. A function that accumulates instead is a different function and says so in its name (`extend_…`).

*Why:* the caller can keep one buffer for the life of the program, and responsibility is the same everywhere. This differs from std's `read_line`, which appends, so the doc comment matters.

*Enforced:* review.

### P-REUSE: Reuse a collection instead of building a new one

Keep scratch space in the struct that calls repeatedly and `clear()` it, as `View::open_highlights` does. Use `a.clone_from(&b)` instead of `a = b.clone()`, which keeps `a`'s allocation. Pass `&mut Vec` into a callee instead of returning a `Vec` that is then appended.

*Enforced:* review.

### P-CAPACITY: Give a collection its size when it is known

Use `with_capacity` or `reserve` when the length is known. A `Vec` grows 0, 4, 8, 16 and so on, copying every element at each step.

*Enforced:* review.

---

## Types and sizes

### P-SIZES: Keep hot types small

Types that are copied on every request stay under 128 bytes; above that the compiler calls `memcpy`. Box a large enum variant that is rarely used. Prefer a smaller integer for an index when the range allows it, and convert to `usize` where it is used.

*Enforced:* lint, partly (`enum-variant-size-threshold = 64`, `pass-by-value-size-limit = 64` in `clippy.toml`). Review checks the rest. Measure with `RUSTFLAGS=-Zprint-type-sizes cargo +nightly build --release`.

---

## Iterators and loops

### P-ITERATORS: Iterate, don't collect and don't index

- Return `impl Iterator` instead of a `Vec` when the caller just loops.
- Don't `collect` to iterate again. `extend` an existing collection instead of collecting and appending.
- Implement `size_hint` (and `ExactSizeIterator`) on a custom iterator, so `collect` and `extend` can size their allocation.
- Loop over an iterator or a slice, not over indices: the compiler can drop the per-element bounds check.
- Use `filter_map` instead of `filter` then `map`, and `chunks_exact` instead of `chunks` when the size divides evenly.

*Enforced:* review.

---

---

## Build

### P-BUILD: The measured build is the release profile plus LTO

`just dist` builds with fat LTO, one codegen unit and stripped symbols. `#[inline]` and its relatives stay banned (S-INLINE), because LTO makes the call across crates.

To profile, build with `debug = "line-tables-only"` so the profiler shows source lines, and see the book's profiling chapter for the tools (on macOS: Instruments or `samply`).

*Enforced:* none needed.

