# Agent notes for Atom

Before writing or reviewing code here, read:

- [docs/STYLE.md](docs/STYLE.md): how the Rust is written. Each rule has an `S-…` id and a reason.
- [docs/PERFORMANCE.md](docs/PERFORMANCE.md): how the hot paths (per request, per lock check, per schema install) stay fast. Each rule has a `P-…` id and a reason.
- [CONTRIBUTING.md](CONTRIBUTING.md): setup, `just` recipes, lints, formatting and commits.
- [README.md](README.md): the architecture and the current design. Design against the README.

`just check` is the gate, and it must pass. `clippy.toml` holds the lint thresholds that enforce these rules. The guides and tooling come from [vincbro/wend](https://github.com/vincbro/wend).

Reviews are skills in `.claude/skills/`, and none of them edits code except `commit`: each reports findings and asks which to implement, and only those get implemented.

- `style-review` checks code against every rule in docs/STYLE.md.
- `perf-review` checks code against docs/PERFORMANCE.md, with attention to the hot paths.
- `project-review` runs `just check`, then both, and merges the findings into one numbered list. Use it when asked to review, and run it on your own changes before you call any code change done.
- `commit` runs `project-review` on the diff, applies the fixes the person accepts, then splits the changes into commits and shows the messages before committing. `/commit direct` skips the review.

The project plan in `writeups/plan/` is the signed scope. Don't widen the scope without saying so.

## Commits and generated files

- **Never sign commits.** No `Co-Authored-By`, no "Generated with" lines, no other trailers, and never `-S`/`--gpg-sign`. The author is credited alone; AI is used here for review and for writing commit messages.
- Only Typst sources of the writeups are tracked. Generated PDFs are ignored (`.gitignore`).
