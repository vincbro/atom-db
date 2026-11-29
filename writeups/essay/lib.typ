// Helpers shared by the template and the chapters: colours, number formatting,
// "not measured yet" placeholders, tables, bar charts and diagram nodes.

// The school template asks for Times and Avant Garde. Avant Garde is not
// installed here and Typst warns about every missing family, so the heading list
// starts at Futura, the closest geometric sans. Put "Avant Garde" first if you
// have it.
#let body-font = ("Times New Roman", "Libertinus Serif")
#let head-font = ("Futura", "Avenir Next", "Helvetica Neue")

#let accent = rgb("#518ca9")
#let accent-dark = rgb("#2f6179")
#let reference-colour = luma(165) // published numbers from other systems
#let warn = rgb("#b42318")
#let amber = rgb("#b7791f")

// Set by the template from the `draft` argument; `todo` reads it.
#let draft-on = state("atom-draft", false)

// ------------------------------------------------------------------ Placeholders

// A dashed box standing in for a number that has not been measured yet.
#let missing = box(
  width: 1.5em,
  height: 0.75em,
  baseline: 0.1em,
  radius: 1pt,
  stroke: (paint: warn, thickness: 0.6pt, dash: "dashed"),
)

// A note to self, shown only while `draft` is true. Use it where text is still
// to be written, so the draft shows what goes where and the final build hides it.
#let todo(body) = context {
  if draft-on.get() {
    block(
      width: 100%,
      breakable: true,
      fill: rgb("#fff8e6"),
      stroke: (left: 2.5pt + amber),
      inset: (x: 10pt, y: 7pt),
      radius: (right: 2pt),
      above: 1em,
      below: 1em,
    )[
      #set text(size: 9.5pt, font: head-font)
      #set par(justify: false)
      #text(weight: "bold", fill: amber)[To do \u{2013} ] #body
    ]
  }
}

// ---------------------------------------------------------------------- Numbers

// English formatting: comma between thousands, decimal point.
// `none` (not measured) renders as the dashed box.
#let num(x, digits: 0, unit: none) = {
  if x == none {
    missing
  } else {
    let scale = calc.pow(10, digits)
    let n = int(calc.round(x * scale))
    let whole = str(calc.quo(n, scale))
    let grouped = ""
    for (i, digit) in whole.clusters().enumerate() {
      if i > 0 and calc.rem(whole.len() - i, 3) == 0 {
        grouped += ","
      }
      grouped += digit
    }
    let text-out = if digits == 0 {
      grouped
    } else {
      let frac = str(calc.rem(n, scale))
      while frac.len() < digits {
        frac = "0" + frac
      }
      grouped + "." + frac
    }
    if unit == none { [#text-out] } else { [#text-out\u{a0}#unit] }
  }
}

// a / b, or none when either is missing.
#let ratio(a, b) = if a == none or b == none or b == 0 { none } else { a / b }

// 100 * a / b in percent, or none.
#let percent(a, b) = {
  let r = ratio(a, b)
  if r == none { none } else { r * 100 }
}

// Scaling efficiency in percent: capacity q at n shards against linear scaling
// from the baseline (n0 shards, capacity q0). none when either capacity is missing.
#let efficiency(n, q, n0, q0) = {
  if q == none or q0 == none { none } else { percent(q, (n / n0) * q0) }
}

// ------------------------------------------------------------------------ Tables

// Booktabs-style table: rules above, under the header and below, no verticals.
// `rows` is an array of rows; cells that are `none` print as an en dash.
#let tbl(columns: auto, align: auto, header: (), rows: ()) = {
  set text(size: 10pt)
  table(
    columns: columns,
    align: align,
    stroke: none,
    inset: (x: 6pt, y: 5pt),
    table.hline(stroke: 0.9pt),
    table.header(..header.map(strong)),
    table.hline(stroke: 0.5pt),
    ..rows.flatten().map(cell => if cell == none { [\u{2013}] } else { cell }),
    table.hline(stroke: 0.9pt),
  )
}

// ----------------------------------------------------------------------- Charts

// Colour key for a chart: array of (label, colour).
#let legend(items) = {
  set text(size: 9pt)
  align(center, stack(
    dir: ltr,
    spacing: 16pt,
    ..items.map(((label, colour)) => stack(
      dir: ltr,
      spacing: 5pt,
      box(rect(width: 9pt, height: 9pt, fill: colour, stroke: none), baseline: 1pt),
      label,
    )),
  ))
}

// Horizontal bars, one per row. A row is a dictionary:
//   (label: [..], value: number or none, own: true/false)
// `own: true` draws in the accent colour (Atom), otherwise grey (published
// numbers). A `none` value draws a dashed empty track marked "not measured".
#let bars(rows, unit: none, digits: 0, scale: none) = {
  let known = rows.map(r => r.value).filter(v => v != none)
  let top = if scale != none { scale } else if known.len() > 0 { calc.max(..known) } else { 1 }
  set text(size: 10pt)
  grid(
    columns: (44mm, 1fr, 30mm),
    row-gutter: 7pt,
    column-gutter: 8pt,
    align: (right + horizon, left + horizon, left + horizon),
    ..rows
      .map(r => {
        let colour = if r.at("own", default: false) { accent } else { reference-colour }
        (
          r.label,
          if r.value == none {
            box(width: 100%, height: 11pt, radius: 1pt, stroke: (paint: warn, thickness: 0.6pt, dash: "dashed"))
          } else {
            box(width: 100%, rect(
              width: r.value / top * 100%,
              height: 11pt,
              fill: colour,
              stroke: none,
              radius: (right: 1.5pt),
            ))
          },
          if r.value == none {
            text(fill: warn, style: "italic")[not measured]
          } else {
            num(r.value, digits: digits, unit: unit)
          },
        )
      })
      .flatten(),
  )
}

// ---------------------------------------------------------------------- Diagrams

// A labelled box for architecture diagrams.
#let node(body, fill: white, stroke: 0.7pt + luma(60)) = rect(
  inset: (x: 8pt, y: 6pt),
  stroke: stroke,
  fill: fill,
  radius: 2.5pt,
  align(center + horizon, body),
)

#let arrow = text(fill: luma(90), sym.arrow.r)

// A framed call-out for something the reader should not miss.
#let callout(title, body) = block(
  width: 100%,
  breakable: false,
  inset: (x: 12pt, y: 9pt),
  fill: accent.lighten(88%),
  stroke: (left: 2.5pt + accent),
  radius: (right: 2pt),
  above: 1.1em,
  below: 1.1em,
)[
  #set par(justify: false)
  #text(font: head-font, weight: "bold", size: 9.5pt, fill: accent-dark)[#upper(title)] \
  #body
]
