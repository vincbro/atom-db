# Contributing to Atom

This is a degree project, so the design is set by the [project plan](writeups/plan/ProjektplanExamensarbete.md) and the [README](README.md). For anything that widens the scope, say so first.

## Setup

You need [rustup](https://rustup.rs) and [just](https://github.com/casey/just).

```sh
just toolchain     # installs the pinned Rust, nightly rustfmt, the cargo tools and the git hooks
just atdb status   # runs the CLI from source
just check         # what CI runs: fmt, clippy, docs, tests, dependencies
```

Run `just` on its own to list every recipe.

## Layout

The Rust workspace lives in `crates/`, one flat folder per crate:

- `atom-core`: shared types: `RouteHash`, routing schema, wire and admin protocol, checksum tree. No I/O.
- `atom-client`: the library applications use: local routing, leases, lock handshake, write guards.
- `atom-router`: the library router authors use: schema, leases, locks and the shard-move orchestrator, with an admin API and traits to plug in storage and data movement.
- `atom-api`: the parking API the experiments run against (not published): one database, or the database the routing schema names.
- `atom-lab`: the processes the experiments run (not published): the router as a process, and the propagation measurement.
- `atom-cli`: the operator CLI as a library (commands, argument parsing, admin client) plus a thin `main.rs` that installs the `atdb` binary. Only `main.rs` uses `anyhow`.
- `atom-db`: pure library and the only crate users add. It re-exports `atom-client` (feature `client`, default) and `atom-router` (feature `router`), pinned to the exact same version.

`atom-client` and `atom-router` depend on `atom-core` and never on each other. `atom-cli` depends on `atom-core` only. Every crate publishes only Rust code (`include` in its manifest), never the writeups or docs.

Every crate inherits its version, edition, lints and shared dependencies from the root `Cargo.toml`. Other top-level folders: `writeups/` (project plan and essay), `docs/` (the book: concepts, reference and guides, built with mdBook; see [Documentation](#documentation)), `bench/` (k6 scripts), `infra/` (docker-compose) and `results/` (raw data).

## Style

The rules live in the `code-standards/` submodule, shared with other projects. Run `git submodule update --init` after cloning. What is specific to Atom (gate, hot paths, overrides) is in [STANDARDS.local.md](STANDARDS.local.md).

[code-standards/rust/STYLE.md](code-standards/rust/STYLE.md) is how the Rust is written: layout, naming, errors, API shape, tests and commits, each rule with its reason. Most rules are enforced by the checks below. The rest are flagged in review, citing the rule's `S-…` id.

[code-standards/rust/PERFORMANCE.md](code-standards/rust/PERFORMANCE.md) is the same for the code that runs on every request: what may allocate, what is borrowed and what is measured, each rule with an id (`P-…`) and a reason.

To check a change against the rules tools can't enforce, ask your coding agent to run the `review` skill (`.claude/skills/review/SKILL.md`). It runs `just check`, then reviews the Rust against both rule files, and lists what it found without changing anything. Any agent that reads [AGENTS.md](AGENTS.md) finds them.

## Before you push

`just check` needs to pass before you push. It checks formatting, clippy and rustdoc warnings, tests, and dependencies (below). On a pull request, CI also checks every commit message (see [Commits](#commits)).

## Documentation

The book lives in `docs/` and is built with [mdBook](https://rust-lang.github.io/mdBook/) (`cargo install mdbook`). `just book` serves it locally and rebuilds as you edit, and `just book-build` writes the site to `docs/book/`. A pull request that touches `docs/` checks that the book builds, and a push to main publishes it to GitHub Pages.

Write a chapter in the same change that builds what it describes, and document only what exists: a design that is not built belongs on the status page. Examples that are not complete programs are marked `rust,ignore`, so check by hand that they match the code.

## Benchmarks

Two kinds, with different jobs:

- **Micro-benchmarks** (`just bench`) use [criterion](https://github.com/criterion-rs/criterion.rs) and time the hot paths on their own: the routing lookup, the lock check, schema install. criterion compares each run with the previous one on the same machine. To compare against a fixed point, save a baseline:

  ```sh
  just bench --save-baseline before
  just bench --baseline before
  ```

- **Load tests** live in `bench/` and use k6. They produce the results the thesis reports. Their raw data, configuration and program versions are saved under `results/` so every run can be repeated.
  - `just load single 4000,7000,8000 --runs 5` resets the data before every run, runs `bench/workload.js` at each rate while sampling CPU, memory, network and connections per container, and writes the raw runs to `results/<system>/rate-<n>/run-<m>/`. It refuses a tree with uncommitted changes (`--allow-dirty` overrides), so the commit in `meta.json` reproduces the run. Needs docker and k6.
  - `just report single --load-rps 4000` prints the medians per rate and the capacity (the highest rate that passes with every lower rate passing too: 99 percent success, p95 under 250 ms), and writes `capacity`, `latency` and the versions into `writeups/essay/data/results.yaml`.

Benchmarks aren't part of `just check`, but clippy lints them like any other code. A change made for speed cites a measurement (P-MEASURE).

## Dependencies

Declare every dependency once, in `[workspace.dependencies]` in the root `Cargo.toml`, and pull it into a crate with `name.workspace = true`. `just deps` enforces it:

- `cargo machete` fails on dependencies a crate declares but never uses.
- `cargo deny` (configured in `deny.toml`) fails on crates with known vulnerabilities, licenses that don't fit MIT OR Apache-2.0, dependencies used by more than one crate but not shared through the workspace, and sources other than crates.io. It also reports duplicate versions, without failing.

`just fix` applies clippy's automatic fixes and formats, which clears most lints on its own.

## Lints

The lint policy lives in `[workspace.lints]` in the root `Cargo.toml`. In short:

- clippy's `all`, `pedantic` and `cargo` groups are on, plus a set of `restriction` lints chosen to enforce [code-standards/rust/STYLE.md](code-standards/rust/STYLE.md). Each is listed with its reason, or the `S-…` rule it enforces. Thresholds, such as nesting depth and the banned names, live in `clippy.toml`.
- **No printing in libraries.** Log or return errors instead. The `atom-cli` crate (`atdb`) may print, with a local `#[allow]` on the items that need it.
- **No `unwrap()`, `panic!` or `std::process::exit` outside tests.** A panic drops live connections and can leave a range locked, and `exit` skips cleanup. Use `?`, or `expect("...")` stating the invariant when one really holds.
- **Docs where they add insight, not everywhere** (S-DOCS).
- **Fields are all public or all private** (S-FIELDS).
- **Code stays flat.** Nothing nests deeper than 4 blocks (S-FLAT).
- **Unsafe is opt-in per site.** Mark it with `#[allow(unsafe_code, reason = "...")]` and put a `// SAFETY:` comment on every `unsafe` block.
- **Escape hatches are local.** Silence a lint with `#[allow(lint)]` on the smallest item that needs it, never crate-wide.

The toolchain is pinned in `rust-toolchain.toml`, so everyone sees the same lints. A toolchain bump goes in its own change, which fixes or allows (with a reason) any new lints it brings.

## Formatting

`just fmt` formats everything, and `just check` fails on anything it would change:

- Rust: rustfmt with the options in `rustfmt.toml`. The import options (S-IMPORTS) are nightly-only, so `just fmt` runs the nightly pinned as `fmt_toolchain` in the `justfile`, and `just toolchain` installs it. `.helix/languages.toml` points Helix at the same nightly.
- `Cargo.toml` dependency tables: sorted alphabetically by `cargo sort`.
- Every TOML file: formatted by `taplo` (`taplo.toml`).

## Commits

Commit messages follow S-COMMITS: `area: lowercase imperative summary`, at most 72 characters with no trailing period, then a blank line and a body saying why.

```
router: wait for lock confirmations before the final diff

The final checksum diff ran as soon as the lock was sent, so a write
still in flight on a slow client could land after the comparison. Wait
until every client has confirmed or its lease has lapsed.
```

`just hooks`, run by `just toolchain`, installs a commit-msg hook that rejects anything else, and CI runs the same check (`just commits`) on every commit in a pull request.

## Releases

Every crate shares one version, set in `[workspace.package]` in the root `Cargo.toml`. Change it with `just bump <version>`, never by hand. `just publish` checks crates.io first and refuses to start if any crate's version is already published, then publishes in dependency order (`atom-core` first, `atom-db` last). `just publish --dry-run` uploads nothing. The measured binaries are built with `just dist` (fat LTO, one codegen unit, stripped). `cargo build --release` stays quick for day-to-day work.

## License

Unless you say otherwise, any contribution is dual-licensed as MIT OR Apache-2.0, with no additional terms or conditions.
