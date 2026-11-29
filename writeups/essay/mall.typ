// Layout for the examensrapport, modelled on "Examensrapport mall NET25":
// A4, Times body, geometric sans headings, report title on even pages and
// chapter title on odd pages, roman page numbers before the first chapter.
//
// Usage (see Examensrapport.typ):
//   #show: rapport.with(title: .., author: .., ..)
//
// Nothing in here is specific to Atom, so chapters never need to touch it.

#import "lib.typ": *

#let logo-path = "/plan/assets/yh-akademin-logo.png"

// The chapter shown in an odd page's header: the first one that starts on the
// page, otherwise the last one before it.
#let chapter-on(page-number) = {
  let chapters = query(heading.where(level: 1))
  let starting = chapters.filter(h => h.location().page() == page-number)
  let earlier = chapters.filter(h => h.location().page() < page-number)
  if starting.len() > 0 {
    starting.first().body
  } else if earlier.len() > 0 {
    earlier.last().body
  } else {
    []
  }
}

#let title-page(
  title,
  subtitle,
  author,
  programme,
  company,
  supervisor,
  date,
  draft,
) = {
  set page(header: none, footer: none)
  set par(justify: false)
  image(logo-path, width: 70mm)
  v(1fr)
  block(width: 100%, stroke: (top: 2.5pt + accent), inset: (top: 14pt))[
    #text(font: head-font, size: 11pt, tracking: 0.12em, fill: accent-dark, weight: "bold")[#upper[Degree project]]
    #v(6pt)
    #text(font: head-font, size: 30pt, weight: "bold", hyphenate: false)[#title]
    #v(8pt)
    #text(font: head-font, size: 15pt, fill: luma(70))[#subtitle]
  ]
  v(22mm)
  grid(
    columns: (32mm, 1fr),
    row-gutter: 9pt,
    ..(
      ([Author], strong(author)),
      ([Programme], if programme == none { missing } else { programme }),
      ([Company], company),
      ([Supervisor], supervisor),
      ([Date], date),
    )
      .map(((label, value)) => (
        text(font: head-font, size: 9.5pt, fill: luma(90), tracking: 0.05em)[#upper(label)],
        value,
      ))
      .flatten(),
  )
  v(1fr)
  if draft {
    block(
      width: 100%,
      fill: rgb("#fff8e6"),
      stroke: (left: 2.5pt + amber),
      inset: 9pt,
      text(size: 10pt)[
        #text(weight: "bold", fill: amber)[Draft. ]
        Atom figures that have not been measured yet appear as dashed boxes and must be filled in before submission.
      ],
    )
  }
  pagebreak()
}

// Front matter navigation: contents, then lists of figures and tables.
#let contents() = {
  [
    #show outline.entry.where(level: 1): it => {
      v(0.7em, weak: true)
      strong(it)
    }
    #outline(title: [Contents], depth: 2, indent: auto)
  ]
  pagebreak(weak: true)
  outline(title: [Figures], target: figure.where(kind: image))
  v(1.2em)
  outline(title: [Tables], target: figure.where(kind: table))
}

#let rapport(
  title: none,
  subtitle: none,
  short-title: none,
  author: none,
  programme: none,
  company: none,
  supervisor: none,
  date: none,
  draft: false,
  body,
) = {
  draft-on.update(draft)

  set document(title: title, author: author)
  set text(font: body-font, size: 11pt, lang: "en", hyphenate: true)
  set par(justify: true, leading: 0.62em, spacing: 1em, linebreaks: "optimized")
  set list(indent: 6pt, body-indent: 8pt, marker: ([•], [–]))
  set enum(indent: 6pt, body-indent: 8pt)
  set outline(indent: 1.2em)
  set table(stroke: none)

  set page(
    paper: "a4",
    margin: (top: 27mm, bottom: 25mm, left: 35mm, right: 25mm),
    numbering: "i",
    header: context {
      let physical = here().page()
      if physical > 1 {
        let shown = counter(page).get().first()
        let label = if calc.even(shown) { short-title } else { chapter-on(physical) }
        set text(font: head-font, size: 8.5pt, fill: luma(70))
        block(width: 100%, stroke: (bottom: 0.4pt + luma(150)), inset: (bottom: 4pt))[
          #if draft [#text(fill: warn, weight: "bold")[DRAFT]]
          #h(1fr)
          #label
        ]
      }
    },
    footer: context {
      if here().page() > 1 {
        align(center, text(font: head-font, size: 9pt, counter(page).display(page.numbering)))
      }
    },
  )

  // Headings: numbered with the chapter number in the accent colour. References
  // print "chapter 3" or "section 3.2".
  set heading(supplement: [section])
  show heading.where(level: 1): set heading(supplement: [chapter])
  show heading: set text(font: head-font, weight: "bold", hyphenate: false)
  show heading.where(level: 1): it => {
    pagebreak(weak: true)
    block(above: 0pt, below: 22pt, {
      if it.numbering != none {
        text(size: 13pt, fill: accent, tracking: 0.1em)[
          #upper[Chapter #counter(heading).display("1")] \
        ]
        v(2pt)
      }
      text(size: 26pt, it.body)
    })
  }
  show heading.where(level: 2): set text(size: 15pt)
  show heading.where(level: 2): set block(above: 1.9em, below: 0.9em)
  show heading.where(level: 3): set text(size: 12pt)
  show heading.where(level: 3): set block(above: 1.5em, below: 0.7em)
  show heading.where(level: 4): set text(size: 11pt, style: "italic")
  show heading.where(level: 4): set block(above: 1.2em, below: 0.5em)

  // Figures and tables: captions under figures and over tables, numbered
  // "Figure 1" / "Table 1" through lang: "en".
  set figure(gap: 11pt)
  set figure.caption(separator: [. ])
  show figure.caption: it => {
    set text(size: 9.5pt)
    set par(justify: false)
    context {
      let label = [#it.supplement\u{a0}#it.counter.display(it.numbering)]
      text(weight: "bold", font: head-font, size: 9pt, fill: accent-dark)[#label]
      it.separator
      it.body
    }
  }
  show figure: set block(above: 1.6em, below: 1.6em)
  show figure.where(kind: table): set figure.caption(position: top)

  // Cross-references and links.
  show ref: set text(fill: accent-dark)
  show link: set text(fill: accent-dark)

  // Code.
  show raw: set text(font: ("Menlo", "DejaVu Sans Mono"), size: 0.88em)
  show raw.where(block: true): it => block(
    width: 100%,
    fill: luma(247),
    stroke: 0.5pt + luma(220),
    inset: 9pt,
    radius: 2pt,
    breakable: false,
    it,
  )
  show raw.where(block: false): box.with(
    fill: luma(240),
    inset: (x: 0pt, y: 0pt),
    outset: (x: 2pt, y: 3pt),
    radius: 2pt,
  )

  // Bibliography: unnumbered heading, hanging indent.
  show bibliography: set heading(numbering: none)
  show bibliography: set par(justify: false)

  title-page(title, subtitle, author, programme, company, supervisor, date, draft)

  body
}
