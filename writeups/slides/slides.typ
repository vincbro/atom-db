// Presentationen. Build from the repo root:  just slides
// Svensk text, tekniska termer på engelska. Every measured number comes from
// ../essay/data/results.yaml; a value not yet measured prints as a dashed box.

#import "@preview/touying:0.8.0": *
#import themes.metropolis: *
#import "../essay/lib.typ": accent, accent-dark, missing, node, reference-colour
#import "../essay/data.typ": results

#show: metropolis-theme.with(
  aspect-ratio: "16-9",
  footer-progress: true,
  config-info(
    title: [Sharding av PostgreSQL med local routing],
    subtitle: [Push-baserad routing i prototypen Atom],
    author: [Vincent Brodin],
    institution: [Examensarbete · ParkingAid AB],
    date: [December 2026],
  ),
  config-colors(primary: accent, primary-light: accent.lighten(60%), secondary: accent-dark),
)
#set text(font: ("Avenir Next", "Helvetica Neue"), size: 21pt, lang: "sv")

// Swedish number format: space between thousands, decimal comma.
#let tal(x, digits: 0, unit: none) = {
  if x == none { return missing }
  let parts = str(calc.round(float(x), digits: digits)).split(".")
  let whole = parts.first().clusters().rev().chunks(3).map(c => c.rev().join()).rev().join("\u{202f}")
  let frac = parts.at(1, default: "")
  let out = if digits == 0 { whole } else { whole + "," + frac + "0" * (digits - frac.len()) }
  if unit == none { out } else { [#out\u{a0}#unit] }
}

#let tabell(header, ..rows) = table(
  columns: (1fr,) + (auto,) * (header.len() - 1),
  align: (x, y) => if x == 0 { left } else { right },
  stroke: (x, y) => (bottom: if y == 0 { 1pt } else { 0.4pt + luma(200) }),
  inset: (x: 10pt, y: 8pt),
  table.header(..header.map(strong)),
  ..rows.pos().flatten(),
)

#let pil = text(fill: luma(90), sym.arrow.r)

#title-slide()

= Problemet

== När en databas inte räcker

- En databas är enkel, men klarar bara en viss mängd data och trafik
- *Sharding:* datan delas upp på flera databaser
- Varje request måste då hamna på rätt shard
- Vanlig lösning: en proxy eller coordinator framför databaserna
  - den ligger i vägen för *varje* request
  - extra latency, möjlig flaskhals och single point of failure

== Frågeställning

Hur kan en control service leverera routing-data till lokala routing tables i varje API-instans, *utan att vanliga requests passerar den*?

Vilka mätbara skillnader finns mellan *push*, *pull* och en *single database*?

== Tre lösningar

#tabell(
  ([Lösning], [Router i request path]),
  ([*Single:* en PostgreSQL utan sharding], [Ingen router]),
  ([*Pull:* instansen kontrollerar routing-versionen före varje request], [Ja]),
  ([*Push:* routern skickar ändringar över persistenta TCP-anslutningar], [Nej]),
)

Pull och push delar routing table och installationskod.

= Design

== Data plane och control plane

#align(center + horizon, scale(140%, reflow: true, grid(
  columns: 5,
  column-gutter: 14pt,
  row-gutter: 12pt,
  align: center + horizon,
  node[Client], pil,
  node(stroke: 1.5pt + accent)[API-instans \ #text(size: 15pt)[local routing table]], pil,
  stack(spacing: 8pt, node[PostgreSQL A], node[PostgreSQL B], node[PostgreSQL C]),
  [], [], text(size: 15pt)[#sym.arrow.t.b persistenta TCP-anslutningar], [], [],
  [], [], node(fill: luma(230))[Router \ #text(size: 15pt)[control service]], [], [],
)))

== Routing i två lager

Customer id hashas till en `RouteHash`, som även sparas på varje rad.

+ *Overrides:* hash table för enskilda kunder, $O(1)$
+ *Ranges:* sorterad array med hash ranges, binary search

- Tabellen är immutable och byts med en atomic pointer swap
- Varje request ser därför en konsekvent version
- En tung kund kan flyttas ut med en override

== Leases och locks

- Varje routing table har en *lease* (TTL), som förnyas via heartbeats
- Routern vet när en frånkopplad instans senast kan skriva
- *Range locks* stoppar nya writes bara i det område som flyttas
- Reads blockeras aldrig av ett lock

#v(0.5em)
När en lease gått ut:
- *Strict TTL:* instansen slutar svara
- *Soft TTL:* reads fortsätter (kan vara stale), writes nekas

== Shard move

#tabell(
  ([Steg], [Writes till området]),
  ([1. *Copy:* raderna kopieras från A till B], [Tillåtna]),
  ([2. *Lock:* alla instanser bekräftar], [Väntar]),
  ([3. *Compare:* checksum trees jämförs, skillnader rättas], [Väntar]),
  ([4. *Unlock:* ny routing table pekar på B], [Går till B]),
  ([5. *Prune:* området tas bort från A], [Går till B]),
)

Invariant: ingen bekräftad write får gå förlorad eller hamna på fel shard.

= Resultat

== Testmiljö

- Rust med Axum och SQLx, PostgreSQL #results.environment.postgres_version
- Docker-containrar på *en* dator, #results.environment.vm_cores CPU-kärnor per container
- Load generator: k6 #results.environment.k6_version
- *Capacity:* högsta last med minst 99~% lyckade requests och p95 under 250~ms
- Median av #results.environment.runs_per_level körningar

== Capacity och latency

#tabell(
  ([Mått], [Single], [Pull], [Push]),
  ([Capacity (requests/s)], ..("single", "pull", "push").map(k => tal(results.capacity.at(k)))),
  ..("p50", "p95", "p99").map(p => (
    [#p vid #tal(results.latency.load_rps) requests/s (ms)],
    ..("single", "pull", "push").map(k => tal(results.latency.at(k).at(p), digits: 1)),
  )),
)

Själva routing-steget: local lookup #tal(results.routing.local_lookup_ns, digits: 1, unit: [ns]),
version check i pull #tal(results.routing.pull_check_ms, digits: 3, unit: [ms]).

== Var tar det stopp?

#tabell(
  ([CPU vid capacity (200~% = fullt)], [API], [Database], [Router]),
  ..(("single", [Single]), ("pull", [Pull]), ("push", [Push])).map(((k, namn)) => {
    let c = results.cpu_at_capacity.at(k)
    (namn, tal(c.api), tal(c.db), if c.router == none [–] else { tal(c.router) })
  }),
)

- Single och push: den *enda* databasen är närmast sin gräns
- Pull: stannar tidigare, trolig orsak är extra round trip till routern

== Hur push förväntas skala

Gränsen i testet är *en* databas, inte ett sharded system.

- *Fler shards:* många små kunder kan spridas på så många som behövs
- *Fler API-instanser:* när API:et blir flaskhalsen
- Routern ligger inte i request path i något av stegen
- *Gränser:* connections (instanser × shards), routerns control plane, enskilda tunga kunder
- I drift: längre nätverkstid mot databasen påverkar p95

#text(size: 16pt)[Resonemang utifrån designen, inte ett mätresultat.]

== Routerns resursanvändning

#tabell(
  ([API-instanser], [Push CPU (%)], [Pull CPU (%)]),
  ..results.router_resources.map(r => (
    [#r.instances], tal(r.push_cpu, digits: 1), tal(r.pull_cpu, digits: 1),
  )),
)

Vid 70~% av capacity.

== Scaling och propagation

#grid(columns: (1fr, 1fr), column-gutter: 30pt,
  tabell(([Shards], [Requests/s]), ..results.scaling.map(s => ([#s.shards], tal(s.qps)))),
  tabell(([Instanser], [p95 (ms)]), ..results.propagation.map(p => ([#p.instances], tal(p.p95, digits: 2)))),
)

Propagation: tiden tills alla instanser installerat och bekräftat en ny version.

== När routern är nere

#tabell(
  ([Lösning], [Lyckade requests (%)], [Recovery (s)]),
  ..(("pull", [Pull]), ("push-strict", [Push, strict TTL]), ("push-soft", [Push, soft TTL])).map(((k, namn)) => (
    namn, tal(results.outage.at(k).success, digits: 1), tal(results.outage.at(k).recovery_s, digits: 1),
  )),
)

Routern nere i #results.outage_seconds sekunder, lease 5 sekunder.

== Shard move under last

#tabell(
  ([Mått], [Resultat]),
  ([Flyttade rader (median)], tal(results.move.rows)),
  ([Total tid], tal(results.move.total_s, digits: 1, unit: [s])),
  ([Write lock, median], tal(results.move.lock_ms_p50 / 1000, digits: 1, unit: [s])),
  ([Förlorade writes], [#tal(results.move.lost_writes) av #tal(results.move.acknowledged_writes)]),
  ([Writes till A efter sista jämförelsen], tal(results.move.wrong_shard_writes)),
)

#results.move.runs körningar, #results.move.rate_rps requests/s, en API-instans.

= Slutsatser

== Vad kostar det?

- Routern ligger utanför request path, och push har lokal lookup
- Priset är leases, locks och acknowledgements att hålla reda på
- Write lock växer med storleken på området som flyttas
- Slutsatserna gäller prototypen och testmiljön: en dator, konstruerad workload

== Fortsatt arbete

- Automatisk rebalancing
- Replication av data och router
- Locks även för pull-instanser
- Kortare write locks: convergence rounds och checksums i databasen

#focus-slide[Frågor?]
