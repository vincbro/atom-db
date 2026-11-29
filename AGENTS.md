# Agent notes for Atom

Before writing or reviewing code here, read:

- [README.md](README.md): the architecture and the current design. Design against the README.
- [CONTRIBUTING.md](CONTRIBUTING.md): setup, `just` recipes, lints, formatting and commits.
- [STANDARDS.local.md](STANDARDS.local.md): the gate, the hot paths and the overrides of this project.

`just check` is the gate, and it must pass. `clippy.toml` holds the lint thresholds that enforce the style rules.

The project plan in `writeups/plan/` is the signed scope. Don't widen the scope without saying so.

## Code standards

Rules live in `code-standards/` (a submodule). Read `code-standards/<language>/` before writing or reviewing code in that language, and `STANDARDS.local.md` for what is specific to this project.
Use the `review` skill to review a change and the `commit` skill to commit. Run `review` on your own changes before you call any code change done.

## Commits and generated files

- **Never sign commits.** No `Co-Authored-By`, no "Generated with" lines, no other trailers, and never `-S`/`--gpg-sign`. The author is credited alone; AI is used here for review and for writing commit messages.
- Only Typst sources of the writeups are tracked. Generated PDFs are ignored (`.gitignore`).
