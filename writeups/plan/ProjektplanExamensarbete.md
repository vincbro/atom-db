# Projektplan för examensarbete

- **Studerande:** Vincent Brodin
- **Företag:** ParkingAid AB
- **Handledare:** Ludwig Jörgensborg
- **Period:** 17 september till 4 december 2026

## Syfte

Examensarbetet undersöker hur data i PostgreSQL kan delas upp mellan flera servrar med sharding. Målet är att vanliga anrop ska gå direkt till rätt databas utan att först passera en central tjänst.

Jag bygger en prototyp i Rust med PostgreSQL. Varje API-instans använder en lokal routingtabell för att välja rätt databas. En central styrtjänst skickar ut ändringar via fasta anslutningar. Jag jämför denna pushmodell med en pullmodell där API-instansen kontrollerar routingversionen hos styrtjänsten före varje anrop.

Resultatet ska visa vilken extra kostnad sharding medför och hur snabbt och säkert routingändringar sprids. Det ska också visa hur systemet fungerar vid avbrott och shardflyttar. Utifrån detta bedömer jag lösningens prestanda, tillgänglighet och risker.

## Problemformulering

En databas är enkel att använda men kan bara hantera en viss mängd data och trafik. Sharding kan öka kapaciteten genom att fördela data mellan flera databaser. Samtidigt blir routing, ändringar och felsökning mer komplicerade.

**Huvudfråga:** Hur kan en styrtjänst skicka routingdata till API-instansers lokala routingtabeller utan att vanliga anrop behöver passera styrtjänsten? Vilka mätbara skillnader finns mellan pushmodellen, pullmodellen och en enda databas?

Studien ska besvara följande delfrågor:

- Hur påverkar pushmodellen och pullmodellen systemets kapacitet och svarstid?
- Hur påverkar antalet API-instanser styrtjänstens resursbruk?
- Hur snabbt når en ny routingversion alla anslutna API-instanser?
- Hur hanterar systemet frånkopplade API-instanser och gammal routingdata?
- Vad händer med tillgängligheten när styrtjänsten inte kan nås?
- När kan systemet aktivera en ny routingversion utan att skrivningar försvinner eller hamnar på fel shard under en shardflytt?

Arbetet omfattar lokal routing, push och pull av routingdata, virtuella shards, felhantering, shardflytt och mätning. Det omfattar inte distribuerad konsensus, automatisk ombalansering, full drift i flera regioner, replikering, katastrofåterställning eller tjänsteupptäckt för produktion. En kund finns alltid på en enda shard. Därför undersöker jag inte frågor, joins eller transaktioner som använder flera shards.

## Metod

### Prototyp och testdata

Jag bygger API:t, routingfunktionen och styrtjänsten i Rust. Jag använder Axum och SQLx mot PostgreSQL. Jag väljer Rust för att hålla prototypens egen resursanvändning låg, så att mätningarna främst visar arkitekturens kostnad. Språket kompileras till maskinkod och har ingen automatisk minnesrensning som kan orsaka pauser. Rusts system för ägarskap och typer skyddar minnet och styr hur data delas mellan trådar. PostgreSQL är vanligt, väl dokumenterat och enkelt att köra lokalt.

Varje datapost tillhör en kund, och kundens id används som shardnyckel. Många virtuella shards fördelas över ett mindre antal fysiska databaser. De virtuella shardsen gör det möjligt att flytta en del av datan utan att ändra shardnyckeln.

Testdatan innehåller många kunder med olika mycket data och trafik. Några kunder står för en stor del av belastningen, men varje kund ryms i en virtuell shard. Alla test använder samma tabeller, index, frågor och anslutningspooler.

### Arkitekturer

Jag jämför tre lösningar:

1. **Referens:** en PostgreSQL-databas utan sharding.
2. **Pullmodell:** sharding med lokal routing och kontroll av routingversionen hos styrtjänsten före varje anrop.
3. **Pushmodell:** sharding med lokal routing där styrtjänsten skickar ut ändringar.

I pushmodellen går vanliga anrop från klienten via API:t och den lokala routingtabellen till PostgreSQL. Detta är dataplanet. Styrtjänstens fasta anslutningar till API-instanserna bildar ett separat styrplan. Där skickar styrtjänsten routingändringar utan att ligga i de vanliga anropens väg.

Varje routingtabell har ett versionsnummer som höjs vid varje ändring. API-instansen installerar bara en nyare version och bekräftar när installationen är klar. När instansen ansluter igen skickar den sitt nuvarande versionsnummer och får ny routingdata vid behov. Om styrtjänsten är nere fortsätter API-instansen att använda den senaste tabellen som den har tagit emot. Routingändringar och shardflyttar väntar tills kontakten är återställd.

Vid en shardflytt förbereder systemet en ny routingversion medan den gamla fortfarande används. Först kopieras och kontrolleras datan i måldatabasen. Under den sista synkroniseringen pausas skrivningar till den berörda sharden. Systemet tar den nya versionen i bruk först när berörda API-instanser har tagit emot och bekräftat den. Alla versioner och bekräftelser sparas för granskning i efterhand.

### Försök

k6 skickar en blandning av läsningar och skrivningar. Belastningen höjs stegvis. Efter en uppvärmning körs varje nivå flera gånger. Databaserna återställs till samma läge före de körningar som ska jämföras.

Följande försök genomförs:

- Kapacitet och svarstid i referenssystemet, pullmodellen och pushmodellen.
- Ökad anropstakt utan ändrad routing.
- Fler API-instanser och styrtjänstens resursbruk.
- Tid för att sprida och bekräfta en ny routingversion.
- Frånkoppling, återanslutning och en API-instans med gammal routingdata.
- Routingändring medan en API-instans eller styrtjänsten är nere.
- Shardflytt medan en ny routingversion sprids.
- Jämn och ojämn belastning över flera databaser.

Systemet körs på en eller flera likvärdiga virtuella servrar. Jag dokumenterar serverresurserna och håller dem lika mellan försöken. Belastningsverktyget körs med egna resurser.

### Mätvärden och analys

Jag mäter följande:

- Skickade, lyckade och misslyckade anrop per sekund.
- Svarstidens median samt p95 och p99, alltså den 95:e och 99:e percentilen.
- Användning av processor, minne, nätverk och anslutningar i varje del av systemet.
- Styrtjänstens resursbruk vid olika antal API-instanser.
- Tid för att sprida, installera och bekräfta en ny version.
- Antal anrop som använder gammal routingdata.
- Fortsatt trafik när styrtjänsten är nere.
- Tid, fel och avbrott under en shardflytt.
- Anrop som skickas till fel shard och skillnader mellan datan i källan och målet.

En körning räknas som korrekt om inga bekräftade skrivningar försvinner eller hamnar på fel shard. Jag definierar kapacitet som den högsta belastning där minst 99 procent av anropen lyckas och p95 är under 250 millisekunder. Resultaten visas i grafer över kapacitet, svarstid, resursanvändning, lastfördelning och systemets beteende under ändringar.

### Jämförelse och felkällor

Jag jämför resultaten med Neki och Citus på arkitekturnivå, men inte i prestandatest. Jämförelsen visar vilka problem prototypen löser, vilka frågor som återstår och när en etablerad lösning passar bättre.

Slutsatserna gäller bara den här prototypen och testmiljön. Jag sparar källkod, testskript, rådata, programversioner och konfigurationer så att försöken går att upprepa.

## Tidplan

Arbetet genomförs hos ParkingAid AB från den 17 september till den 4 december 2026.

- **Vecka 1:** Fastställa krav, avgränsning, datamodell, shardnyckel och mätvärden.
- **Vecka 2:** Bygga referenssystemet med en databas samt skapa testdata och belastningstest.
- **Vecka 3:** Införa virtuella shards och den centrala styrtjänsten.
- **Vecka 4:** Bygga lokal routing och versionskontroll per anrop.
- **Vecka 5:** Bygga push, fasta anslutningar och bekräftelser.
- **Vecka 6:** Bygga shardflytt och testa avbrott, återanslutning och inaktuella versioner.
- **Vecka 7:** Genomföra upprepade prestanda- och ändringstester.
- **Vecka 8:** Analysera rådata och skapa grafer.
- **Vecka 9:** Jämföra arkitekturen med befintliga lösningar och skriva rapporten.
- **Vecka 10:** Granska metod, resultat, slutsatser och felkällor. Slutföra arbetet.

## Signaturer

**Studerande:** Vincent Brodin  
Signatur: ________________________________________

**Handledare:** Ludwig Jörgensborg  
Signatur: ________________________________________
