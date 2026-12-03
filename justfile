set shell := ["bash", "-uc"]

# rustfmt's import options (code-standards/rust/STYLE.md S-IMPORTS) are nightly-only, so formatting
# runs on this pinned nightly. Bump it like the toolchain: in its own change.
fmt_toolchain := "nightly-2026-10-13"

# List available recipes
default:
    @just --list

# Run the CLI from source; extra args go to it: just atdb status --host HOST
atdb *args:
    cargo run -p atom-cli --bin atdb -- {{ args }}

# Build the plan PDF
plan:
    just --justfile writeups/plan/justfile --working-directory writeups/plan pdf

# Build the essay PDF (writeups/essay/output/pdf)
essay:
    @mkdir -p writeups/essay/output/pdf
    typst compile --root writeups writeups/essay/Examensrapport.typ writeups/essay/output/pdf/Examensrapport.pdf

# Build the presentation PDF (writeups/slides/output/pdf)
slides:
    @mkdir -p writeups/slides/output/pdf
    typst compile --root writeups writeups/slides/slides.typ writeups/slides/output/pdf/Presentation.pdf

# Build the workspace
build:
    cargo build --workspace

# Build the binaries that are measured (fat LTO, stripped) into target/dist
dist:
    cargo build --workspace --profile dist --locked

# Format every Rust and TOML file, and sort Cargo.toml dependency tables
fmt:
    cargo +{{ fmt_toolchain }} fmt --all
    cargo sort --workspace --no-format
    taplo fmt

# Apply clippy's automatic fixes, then format
fix:
    cargo clippy --fix --allow-dirty --allow-staged --workspace --all-targets
    cargo +{{ fmt_toolchain }} fmt --all

# The CI gate: run it before you push
check: standards fmt-check clippy doc test deps

# The CI gate with every property test run for 40000 cases instead of 256, which takes
# a few minutes: run it before a release and after touching a stateful type
check-full: standards fmt-check clippy doc test-full deps

# Fail if a managed config file (rustfmt.toml, clippy.toml, taplo.toml, .githooks/commit-msg)
# differs from code-standards/templates: those are changed upstream, never in the project
standards:
    #!/usr/bin/env bash
    set -euo pipefail
    [ -d code-standards/templates ] || { echo "code-standards submodule missing: git submodule update --init" >&2; exit 1; }
    status=0
    for pair in rust/rustfmt.toml:rustfmt.toml rust/clippy.toml:clippy.toml rust/taplo.toml:taplo.toml githooks/commit-msg:.githooks/commit-msg; do
        diff -q "code-standards/templates/${pair%%:*}" "${pair#*:}" >/dev/null 2>&1 \
            || { echo "${pair#*:} differs from code-standards/templates/${pair%%:*}: copy it over, or change it upstream" >&2; status=1; }
    done
    exit $status

# Fail on any file `just fmt` would change
fmt-check:
    cargo +{{ fmt_toolchain }} fmt --all -- --check
    cargo sort --workspace --no-format --check
    taplo fmt --check

# Fail on any lint
clippy:
    cargo clippy --workspace --all-targets --all-features --locked -- -D warnings

# Build the docs; any rustdoc warning fails
doc:
    RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --document-private-items --locked

# Run every test in the workspace
test:
    cargo test --workspace --locked

# Run every test in the workspace, the property tests for 40000 cases each
test-full:
    PROPTEST_CASES=40000 cargo test --workspace --locked

# Run the tests that need PostgreSQL: starts the compose database, wipes and seeds it
test-db:
    docker compose -f infra/docker-compose.yml up -d --wait db
    ATOM_TEST_DATABASE_URL=postgres://atom:atom@localhost:55432/atom cargo test -p atom-api --locked -- --ignored --test-threads=1

# Micro-benchmarks with criterion; it compares with the last run. Load tests
# live in bench/ (k6). Extra args go to criterion: just bench [args]
bench *args:
    cargo bench --workspace -- {{ args }}

# Fail on unused dependencies, or on any cargo-deny check in deny.toml:
# advisories, licenses, dependencies not shared through the workspace, sources
deps:
    cargo machete
    cargo deny --locked check

# Build the docs, private items included, and open a crate's page: just docs [crate]
docs crate="atom_core":
    cargo doc --workspace --no-deps --document-private-items
    open target/doc/{{ crate }}/index.html

# Set every crate's version, internal requirements included: just bump 0.1.0
bump version:
    cargo set-version --workspace {{ quote(version) }}

# Publish order: dependencies first, the atom-db facade last.
publish_order := "atom-core atom-client atom-router atom-cli atom-db"

# cargo itself only notices a duplicate version per crate, mid-publish, which can
# leave the set half published.

# Fail before uploading anything if a crate's version is already on crates.io
publish-check:
    #!/usr/bin/env bash
    set -euo pipefail
    status=0
    for crate in {{ publish_order }}; do
        id=$(cargo pkgid -p "$crate")
        version=${id##*[#@]}
        code=$(curl -s -o /dev/null -w '%{http_code}' -A 'atom-db publish-check' "https://crates.io/api/v1/crates/$crate/$version" || true)
        case "$code" in
            200) printf 'ALREADY PUBLISHED: %s %s. Bump with `just bump <version>` first.\n' "$crate" "$version" >&2; status=1 ;;
            404) printf 'ok: %s %s is new\n' "$crate" "$version" ;;
            *)   printf 'could not check %s %s (HTTP %s)\n' "$crate" "$version" "$code" >&2; status=1 ;;
        esac
    done
    exit $status

# Extra args go to cargo publish, so `just publish --dry-run` uploads nothing.

# Publish every crate in dependency order, after the version check
publish *args: publish-check
    for crate in {{ publish_order }}; do cargo publish -p "$crate" --locked {{ args }} || exit 1; done

# Install the pinned toolchain from rust-toolchain.toml and the nightly rustfmt
# `just fmt` uses, and off CI the cargo tools other recipes call (CI installs
# those prebuilt) and the git hooks
toolchain:
    rustup toolchain install
    rustup toolchain install {{ fmt_toolchain }} --profile minimal --component rustfmt
    @[ -n "${CI:-}" ] || just _tools hooks

# Use the hooks in .githooks: commit-msg checks code-standards/COMMITS.md S-COMMITS
hooks:
    git config core.hooksPath .githooks

# Fail on a commit message that breaks code-standards/COMMITS.md S-COMMITS: just commit-msg <file>
commit-msg file:
    #!/usr/bin/env bash
    set -euo pipefail
    # Comments and the diff `git commit -v` appends aren't part of the message
    message=$(sed '/^# ------------------------ >8 ------------------------$/,$d' {{ quote(file) }} | grep -v '^#' || true)
    subject=$(printf '%s\n' "$message" | head -n 1)
    fail() { printf 'commit message: %s\n  %s\nSee code-standards/COMMITS.md S-COMMITS.\n' "$1" "$subject" >&2; exit 1; }
    # Merges and fixups are rewritten or generated, not written
    [[ "$subject" =~ ^(Merge|fixup!|squash!|amend!) ]] && exit 0
    [[ "$subject" =~ ^[a-z0-9][a-z0-9_/-]*(,\ [a-z0-9][a-z0-9_/-]*)*:\ [^\ ] ]] || fail "first line must be 'area: summary', area lowercase"
    summary=${subject#*: }
    [[ "$summary" =~ ^[a-z0-9\`] ]] || fail "summary must start lowercase (or with \`code\`)"
    [[ "$subject" != *. ]] || fail "first line must not end with a period"
    (( ${#subject} <= 72 )) || fail "first line is ${#subject} characters, at most 72"
    second=$(printf '%s\n' "$message" | sed -n 2p)
    [[ -z "$second" ]] || fail "second line must be blank"

# Check every commit since `base` against code-standards/COMMITS.md S-COMMITS: just commits [base]
commits base="origin/main":
    #!/usr/bin/env bash
    set -euo pipefail
    status=0
    for commit in $(git rev-list --no-merges {{ quote(base) }}..HEAD); do
        git log -1 --format=%B "$commit" > "${TMPDIR:-/tmp}/commit-msg"
        just commit-msg "${TMPDIR:-/tmp}/commit-msg" || { echo "  in $(git log -1 --format=%h "$commit")" >&2; status=1; }
    done
    exit $status

# Each tool only if it's missing: command:crate
_tools:
    for tool in cargo-set-version:cargo-edit cargo-machete:cargo-machete cargo-deny:cargo-deny cargo-sort:cargo-sort taplo:taplo-cli; do command -v "${tool%%:*}" >/dev/null || cargo install --locked "${tool#*:}"; done

# Run the k6 load test at stepped rates and keep the raw runs in results/:
# just load single 200,400,800 [--runs 5 ...]. Needs docker and k6.
load system rates *args: dist
    python3 -I bench/run.py {{ system }} --rates {{ rates }} {{ args }}

# Move a hash range between two databases on the running router (see infra/docker-compose.yml).
# Prints the report: rows copied and the time of each step in microseconds.
move first last source target:
    echo "split {{ first }} {{ last }} {{ source }} {{ target }}" | nc -w 600 127.0.0.1 7100

# Propagation, or a client cut off during a move, into results/ and results.yaml:
# just experiment propagation. Needs no docker.
experiment name *args: dist
    python3 -I bench/experiments.py {{ name }} {{ args }}

# Every experiment of the essay in one go, on an idle machine plugged in: just overnight.
# Try it first with just overnight --rehearse (about 15 minutes).
overnight *args:
    python3 -I bench/overnight.py {{ args }}

# Move half the hash space under load and check every acknowledged write: just move-load
# --runs 5. Needs docker and k6.
move-load *args: dist
    python3 -I bench/move.py {{ args }}

# Kill the router under load and record the success share and recovery time:
# just outage push-strict --ttl-ms 5000. Variants: pull, push-strict, push-soft.
outage variant *args: dist
    python3 -I bench/outage.py {{ variant }} {{ args }}

# Summarise results/<system>, print the capacity, and with --load-rps N fill results.yaml
report system *args:
    python3 -I bench/report.py {{ system }} {{ args }}

# Build the book in docs/ and serve it on http://localhost:3000, rebuilding as you edit
book:
    mdbook serve docs --open

# Build the book into docs/book
book-build:
    mdbook build docs
