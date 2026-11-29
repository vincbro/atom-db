// Examensrapport. Entry point: metadata, then the chapters in order.
//
// Build from the repo root:  just essay
//
// How this is organised
//   Examensrapport.typ   this file: metadata and the order of the chapters
//   mall.typ             layout (title page, headers, headings, figures)
//   lib.typ              helpers: num(), todo[], tbl(), bars(), callout[]
//   data.typ             loads the two data files below
//   data/results.yaml    Atom measurements. `null` = not measured yet.
//   data/baseline.yaml   PlanetScale Neki's published numbers (the baseline)
//   refs.yml             bibliography, cited with @key
//   chapters/            one file per chapter: add, remove or reorder freely
//
// Working with it
//   - Measured a number? Put it in data/results.yaml. Tables, charts and text
//     that use it update on the next build; no chapter needs editing.
//   - Notes to self are written as todo[...] and only show while `draft` is
//     true. Unmeasured numbers always print as dashed boxes, in either mode,
//     so a missing number is never overlooked.
//   - New chapter? Copy a file in chapters/, add an `include` below.
//   - New figure? Use figure(..., caption: [...]) <fig-name> and refer to it
//     with @fig-name; the number follows automatically.

#import "mall.typ": *

// true: yellow to-do boxes and "DRAFT" marks. false: a clean build.
#let draft = false

#show: rapport.with(
  title: "Sharding PostgreSQL with Local Routing",
  subtitle: [The Atom prototype and a comparison with PlanetScale's Neki],
  short-title: "Sharding PostgreSQL with Local Routing",
  author: "Vincent Brodin",
  programme: none, // fill in: programme and cohort
  company: "ParkingAid AB",
  supervisor: "Ludwig Jörgensborg",
  date: "December 2026",
  draft: draft,
)

// Front matter: roman page numbers, unnumbered headings.
#[
  #set heading(numbering: none)
  #include "chapters/00-abstract.typ"
  #include "chapters/01-preface.typ"
  #contents()
]

// Main matter: arabic page numbers from 1, numbered chapters.
#set page(numbering: "1")
#counter(page).update(1)
#set heading(numbering: "1.1")

#include "chapters/02-introduction.typ"
#include "chapters/03-method.typ"
#include "chapters/04-design.typ"
#include "chapters/05-results.typ"
#include "chapters/06-comparison.typ"
#include "chapters/07-discussion.typ"

#bibliography("refs.yml", title: [References], style: "apa")

#[
  #set heading(numbering: none)
  #include "chapters/08-appendices.typ"
]
