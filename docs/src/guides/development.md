# Developing Atom

## Setup

You need [rustup](https://rustup.rs) and [just](https://github.com/casey/just), and `git submodule update --init` after cloning, because the code standards are a submodule.

```sh
just toolchain     # the pinned Rust, the nightly rustfmt, the cargo tools and the git hooks
just check         # what CI runs
just               # lists every recipe
```

## The gate

`just check` must pass before you push. It runs, in order:

| Step | What it checks |
| --- | --- |
| `standards` | The managed config files match `code-standards/templates`. |
| `fmt-check` | Formatting, sorted dependency tables, TOML formatting. |
| `clippy` | The lints in the workspace's `Cargo.toml` and `clippy.toml`. |
| `doc` | rustdoc warnings. |
| `test` | Every test in the workspace. |
| `deps` | Unused dependencies, known vulnerabilities, licenses and sources. |

`just check-full` runs the same with every property test at 40 000 cases instead of 256; run it after touching a stateful type. `just test-db` runs the tests that need PostgreSQL.

## The standards

The rules for how Rust is written live in the `code-standards/` submodule, shared with other projects:

- `code-standards/rust/STYLE.md`: layout, naming, errors, API shape and tests. Each rule has an id (`S-…`) and a reason.
- `code-standards/rust/PERFORMANCE.md`: what may allocate on a hot path and what must be measured (`P-…`).
- `STANDARDS.local.md`: what is specific to Atom: the gate, the hot paths and the overrides.

A change that makes something faster cites a benchmark in its commit message. `just bench` runs the criterion benchmarks, which compare each run with the last.

## Tests

Atom tests its stateful types by **fuzzing against their invariants**: a property test applies random sequences of the public calls and checks the type's invariants after every one, and where a plain model exists it compares the results too. The schema, the lock table, the client's routing and the router each have one. A test is shown to fail by breaking the code on purpose once before it is trusted, and the failing cases proptest saves are committed.

## Commits

Messages are `area: lowercase imperative summary`, with a body saying why, checked by a `commit-msg` hook (`just hooks` installs it). Commits carry no trailers and are not signed.

## This book

The book is [mdBook](https://rust-lang.github.io/mdBook/) under `docs/`.

```sh
just book          # builds it and serves it on http://localhost:3000, rebuilding as you edit
just book-build    # builds it into docs/book/
```

Write a chapter in the same change that builds the thing it describes, and describe only what exists. A design that is not built goes under [Status and roadmap](../status.md).
