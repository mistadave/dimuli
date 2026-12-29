# Plan: Auto-Collage (Vorschläge aus der Galerie)

Stand: 24.12.2026. Umgesetzt in Phase 10.1 und vom Besitzer abgenommen (Meilenstein 14 in [`PLAN.md`](PLAN.md)). Phase 10.2
(Meilenstein 15) hat die Bilderkennung, die gespeicherten Ergebnisse und die große Vorschau ergänzt, Phase 10.3
(Meilenstein 16) die Motive am Bildinhalt; beide sind abgenommen.
Reihenfolge: nach Meilenstein 13, **vor** dem Play Store (Meilenstein 10). Das Signieren für den Store ist der
allerletzte Schritt.

## Ziel

dimuli schlägt Collagen aus der Galerie des Geräts vor: Bilder vom gleichen Tag, Ereignis, Ort usw. Jeder Vorschlag
erscheint als **Mini-Vorschau**, also als kleine, fertig gesetzte Collage. Antippen öffnet die große Vorschau; von dort
öffnet „Als Collage bearbeiten“ ihn im Editor wie eine normale Auswahl.

- **Automatisch:** Der Startbildschirm zeigt **2–3 Vorschläge** (die bestbewerteten über alle Kriterien).
- **Kriterienkatalog:** Über „Mehr Vorschläge“ öffnet sich ein eigener Bildschirm mit allen Kriterien. Wer ein
  Kriterium wählt, sieht dessen Vorschläge als Raster aus Mini-Vorschauen.

## Entscheidungen

### Getroffen (Besitzer, 15.12.2026)

1. **Quelle ist die Galerie, mit Erlaubnis.** Die App fragt nur auf Wunsch (Opt-in) nach `READ_MEDIA_IMAGES`;
   dazu kommt `READ_MEDIA_VISUAL_USER_SELECTED` (Teilzugriff ab Android 14). Wer nicht erlaubt, nutzt die App wie
   bisher.
2. **Zwei getrennte Zustimmungen:** (1) Fotozugriff, (2) Ortsdaten (GPS) als eigene, zweite Abfrage. Ohne die zweite
   Zustimmung liest dimuli kein GPS, und die Ort-Kriterien (K3, K5, K6) bleiben aus; die Motiv-Kriterien (K10, K11, K19–K24) erkennen Fotos am Bildinhalt und brauchen keine Ortsdaten (K11 nutzt sie zusätzlich, wenn erlaubt). Beide sind jederzeit
   in den Einstellungen widerrufbar (siehe „Zustimmungen“).
3. **Alle Kriterien unten** kommen in den Umfang (K1–K18; K19–K24 kamen mit Phase 10.3 dazu). Am 21.12.2026 wurde K17 in Gruppenfotos (K17) und
   Landschaften (K18) geteilt (Phase 10.2, D-14).
4. **Darstellung:** 2–3 automatische Vorschläge auf dem Start, die übrigen über den Kriterienkatalog.

### Während der Umsetzung (Phase 10.1)

- **D-25 Analysefenster und ganze Bibliothek:** Zuerst läuft die teure Analyse mit vier Workern über die letzten 24 Monate, höchstens
  3000 Bilder, neueste zuerst. Mit Ortszustimmung wird danach GPS für alle übrigen Fotos in einem eigenen Lauf nur über EXIF
  gelesen. Zuletzt analysiert ein Hintergrundlauf alle übrigen Fotos (auch ohne Ortszustimmung), neueste zuerst, ohne Alters-
  oder 3000er-Grenze; das Fenster bestimmt also nur noch die Reihenfolge (Entscheid vom 24.12.2026: „2 Jahre limitiert. Es soll
  die ganze Fotobibliothek nehmen.“).
- **D-26 Schnittstelle:** `Platform` liefert nur Systemtatsachen (`AccessFacts`) und Pakete; Zugriff bewerten und Fenster berechnen macht Rust.
- **D-27 Feiertage (Ortszeit):** Neujahr 1.1. 6 Uhr bis 2.1., Ostern Karfreitag bis Ostermontag, Auffahrt Donnerstag bis Sonntag, Pfingsten Samstag bis
  Montag, 1. August, Weihnachten 24.–26.12., Silvester 31.12. 18 Uhr bis 1.1. 6 Uhr.
- **D-28 Datum:** `DATE_TAKEN`, sonst `DATE_MODIFIED`, sonst `DATE_ADDED`. Fotos mit Ersatzdatum zählen nicht für K4.
- **Kalibrierung (Besitzer, 18.12.2026):** Selfies ab 12 % Gesichtsfläche und in mehreren Vorschlägen, Farbthema ab 30 % des ganzen Bildes, 3–9 Fotos je
  Vorschlag, neutraler Titel „Farbige Momente“. Kein Kriterium ist ausgeblendet.

### Geklärt (vor der Umsetzung offen)

| # | Frage | Vorschlag |
|---|---|---|
| O1 | **Play-Store-Regel:** Google erlaubt `READ_MEDIA_IMAGES` nur Apps mit Galerie-Kernfunktion; Ablehnung möglich. | **Entschieden (Besitzer, 15.12.2026): nur eine Variante**, Auto-Collage und die drei Berechtigungen immer drin; keine Flavors. Store-Ablehnung wird in Kauf genommen bzw. in der Store-Phase gelöst. |
| O2 | Erlaubt die Abwägung eine neue Crate für EXIF auf dem Desktop (z. B. `kamadak-exif`)? | Nein, der Desktop nutzt nur das Dateidatum. Die GPS-Logik ist über Unit-Tests mit synthetischen Daten abgedeckt. |
| O3 | Ortsnamen? | Phase 10.4 ergänzt die Titel der Standortkriterien über eine lokale Suche in OpenStreetMap-Daten. Die App liefert keine Ortsdaten mit: Länderpakete, auch die Schweiz, werden über das Menü geladen. |
| O4 | Feiertagsliste | Schweiz: Neujahr, Ostern (Karfreitag–Ostermontag), Auffahrt, Pfingsten, 1. August, Weihnachten, Silvester. |
| O5 | Sollen Analyse-Ergebnisse zwischen Starts gespeichert werden? Leitentscheidung 8 lautet „keine Persistenz“. | Überholt durch Phase 10.2 (D-16): Die Ergebnisse werden nach Zustimmung auf dem Gerät gespeichert, siehe „Was gespeichert wird“. |

## Datenquelle (Android)

### Zustimmungen

Zwei Stufen, beide nur auf Wunsch des Nutzers, nie automatisch beim App-Start. **Grundregel:** Vor jeder Abfrage
zeigt dimuli einen eigenen Erklärbildschirm. Er sagt, **wofür** die Berechtigung gebraucht wird, **was** gelesen wird
und **was nicht** passiert. Das Systemfenster (bzw. die Zustimmung) kommt erst nach „Weiter“ auf diesem Bildschirm.
„Nicht jetzt“ bricht ab, ohne das Systemfenster zu öffnen. So geht keine der (bei Android begrenzten) Abfragen verloren.

1. **Fotozugriff**
   - **Auslöser:** Knopf „Vorschläge aktivieren“ auf der Karte im Start oder im Kriterienkatalog.
   - **Erklärbildschirm** (`PermissionExplainer`, Vollbild mit Symbol, Titel, Punkteliste, Knöpfen „Weiter“ und
     „Nicht jetzt“):
     - Titel: „Collagen aus deiner Galerie vorschlagen“
     - **Wofür:** „dimuli sucht Fotos, die zusammenpassen, zum Beispiel vom gleichen Tag, Wochenende oder Feiertag,
       und zeigt dir fertige Collagen als Vorschlag.“
     - **Was gelesen wird:** „Aufnahmedatum, Bildgröße, Favoriten-Markierung, Album, Kameraangabe und kleine
       Vorschaubilder für Farben, Motive und Gesichter (nur Anzahl und Größe, keine Personenerkennung).“
     - **Was gespeichert wird:** „Die Ergebnisse dieser Analyse, damit Vorschläge beim nächsten Start schneller da
       sind. Sie liegen nur lokal auf deinem Gerät. Du kannst sie jederzeit löschen: Schalte dazu in den Einstellungen
       „Vorschläge anzeigen“ aus.“
     - **Was nicht passiert:** „Deine Fotos und die Ergebnisse verlassen das Gerät nie. Internet nutzt
       dimuli nur für Ortsdaten: für die Paketliste, wenn du „Ortsdaten verwalten“ öffnest, und für die Daten, die du
       lädst.“
     - **Hinweis zum nächsten Schritt:** „Android fragt dich gleich nach dem Zugriff auf Fotos. Du kannst auch nur
       ausgewählte Fotos freigeben.“
   - **„Weiter“** öffnet das Systemfenster für `READ_MEDIA_IMAGES` (mit „Alle erlauben“, „Nur ausgewählte Fotos“ ab
     Android 14 und „Nicht erlauben“). Danach startet der Scan **ohne GPS**, und die Zeit-Kriterien erscheinen.
   - **Abgelehnt:** Die Karte bleibt mit „Vorschläge aktivieren“. Der nächste Versuch zeigt wieder zuerst den
     Erklärbildschirm. Verlangt Android eine Begründung (`shouldShowRequestPermissionRationale`), steht dort
     zusätzlich: „Ohne Zugriff kann dimuli keine Vorschläge machen. Alles andere funktioniert weiter.“
   - **Dauerhaft abgelehnt:** Das System zeigt kein Fenster mehr. Der Erklärbildschirm sagt das und hat statt
     „Weiter“ den Knopf „In den Android-Einstellungen erlauben“ (`open_app_settings`).
2. **Ortsdaten** (eigene, zweite Abfrage)
   - **Auslöser:** einmal direkt nach erteiltem Fotozugriff, sonst nur auf Wunsch (Katalog, Einstellungen).
   - **Erklärbildschirm** (derselbe `PermissionExplainer`):
     - Titel: „Aufnahmeorte nutzen?“
     - **Wofür:** „Damit kann dimuli Fotos vom gleichen Ort und von Reisen zusammenstellen, die Höhe in den Bergen
       anzeigen und Abendstimmung am Sonnenstand erkennen.“
     - **Was gelesen wird:** „Die GPS-Koordinaten und Höhe, die deine Kamera in den Fotos gespeichert hat. dimuli
       fragt nicht nach deinem aktuellen Standort.“
     - **Was gespeichert wird:** „Die Aufnahmeorte deiner Fotos, nur lokal auf deinem Gerät. Du kannst sie jederzeit
       löschen: Schalte dazu in den Einstellungen „Ortsdaten nutzen“ aus.“
     - **Was nicht passiert:** „Foto-Koordinaten bleiben auf diesem Gerät. dimuli sucht Ortsnamen lokal.“
     - Knöpfe „Erlauben“ und „Nein danke“.
   - Hier ersetzt der Erklärbildschirm selbst das Systemfenster, weil `ACCESS_MEDIA_LOCATION` **kein eigenes
     Systemfenster** hat: Android erteilt sie still zusammen mit dem Fotozugriff. Deshalb gilt:
   - Die Zustimmung wird in `settings.txt` gespeichert (`gallery_location = granted | declined | unasked`).
   - Erst bei `granted` ruft Kotlin `MediaStore.setRequireOriginal` auf und liest die GPS-Tags. Bei `declined` oder
     `unasked` öffnet es die Bilder ohne `setRequireOriginal`, sodass Android das GPS entfernt (doppelte Sicherung).
   - Hat das System `ACCESS_MEDIA_LOCATION` trotz Zustimmung nicht erteilt (`checkSelfPermission`), fordert Kotlin
     sie an; bei Ablehnung bleibt GPS aus.
   - Bei „Nein danke“ wird nicht erneut gefragt. Im Kriterienkatalog zeigen die Ort-Kriterien „Ortsdaten nicht
     erlaubt“ und einen Knopf „Erlauben“, der wieder zuerst den Erklärbildschirm öffnet.
3. **Widerruf in den Einstellungen:** Die Schalter „Vorschläge anzeigen“ und „Ortsdaten nutzen“. Ausschalten der
   Ortsdaten löscht alle GPS-Werte und Ort-Vorschläge sofort, auch die gespeicherten; Ausschalten der Vorschläge
   löscht alle gespeicherten Ergebnisse. Unter den Schaltern steht: „Ausschalten löscht die gespeicherten Daten sofort.
   Deine Fotos bleiben erhalten.“ Der Fotozugriff selbst lässt sich nur in den Android-Einstellungen entziehen (das
   löscht die gespeicherten Ergebnisse ebenfalls); ein Knopf „App-Berechtigungen öffnen“ führt dorthin.
   In den Einstellungen verwirft zudem „Fotos neu analysieren“ alle Ergebnisse und Orte (gespeichert und im
   Speicher) und analysiert alles neu; Zustimmungen und Schalter bleiben.
4. **Was gespeichert wird und erneute Erklärung** (Phase 10.2):
   - Gespeichert werden je Foto Gesichtszahl und -fläche, Motivwert, Farbwerte und Kameraangabe (`analysis.bin`) und
     nur mit Ortszustimmung der Aufnahmeort (`locations.bin`), ausschliesslich im App-Speicher, ohne Backup.
   - Bestehende Installationen sehen die neue Foto-Erklärung einmal ohne den Satz zum Systemfenster und mit dem
     Hinweis „Ohne Speicherung funktionieren die Vorschläge weiter. dimuli analysiert deine Fotos dann aber bei jedem
     Start neu. Das dauert länger und braucht mehr Akku.“ Vor der Antwort wird nichts gespeichert. War der Ort schon
     erlaubt, folgt nach „Weiter“ die neue Erklärung zu den Ortsdaten.
   - **Ablehnung Fotos** („Nicht jetzt“): Vorschläge laufen ohne Speicherung weiter; in den Einstellungen stehen der
     Hinweis und der Knopf „Speicherung erlauben“. Andere Erklärungen zeigen dann unter „Was gespeichert wird“:
     „Nichts, weil du die Speicherung nicht erlaubt hast. Du kannst sie in den Einstellungen erlauben.“
   - **Ablehnung Ortsdaten** („Nein danke“ oder Zurück): wie der Schalter „Ortsdaten nutzen“, also keine Ortsnutzung.

### Berechtigungen und Scan

**Berechtigungen** stehen im Manifest. `check-apk.sh` erlaubt genau diese drei (eine Variante, keine Flavors):
`READ_MEDIA_IMAGES`, `READ_MEDIA_VISUAL_USER_SELECTED`, `ACCESS_MEDIA_LOCATION`.

**Zustände:** `Unknown` (noch nie gefragt), `Granted`, `Partial` (nur ausgewählte Fotos, ab Android 14), `Denied`,
`DeniedPermanently` (System fragt nicht mehr; ein Knopf öffnet die App-Einstellungen). Der Zustand wird bei jedem
`onResume` neu geprüft, weil der Nutzer ihn in den Systemeinstellungen ändern kann.

**Scan in Kotlin** (eigene Threads, nie im UI-Thread):

1. MediaStore-Abfrage `Images.Media` mit den Spalten `_ID`, `DATE_TAKEN` (Ersatz: `DATE_ADDED`), `WIDTH`, `HEIGHT`,
   `ORIENTATION`, `IS_FAVORITE`, `BUCKET_DISPLAY_NAME` und `RELATIVE_PATH`. Ausgeschlossen werden `Pictures/dimuli`
   (eigene Exporte), Screenshots (`RELATIVE_PATH` bzw. Bucket „Screenshots“) und Bilder unter 200 px Kante.
   Diese Abfrage erfasst die ganze Galerie (für K4 „An diesem Tag“) und ist billig.
2. **Analysefenster** für die teuren Schritte: zuerst die letzten 24 Monate, höchstens 3000 Bilder, neueste zuerst; alle
   übrigen Fotos folgen im Hintergrund (D-25). Fotos mit gespeicherten, unveränderten Ergebnissen werden übersprungen.
3. EXIF über die eingebaute Klasse `android.media.ExifInterface` (keine neue Abhängigkeit): `OffsetTimeOriginal`. Den
   Objektivnamen `LensModel` kennt die Klasse nicht (sie liefert immer null); ihn liest `collage_core::exif` aus den
   ersten 128 KB der Datei. Ohne Objektivnamen ist die Kamera unbekannt. GPS-Breite/-Länge und `GPSAltitude` nur mit Ortsdaten-Zustimmung (siehe oben), dann über
   `MediaStore.setRequireOriginal(uri)`. Wird die Zustimmung nachträglich erteilt, liest ein zweiter Durchlauf nur
   die GPS-Tags nach. Danach folgt in beiden Fällen ein Hintergrundlauf über die GPS-Tags aller übrigen Fotos und dann die
   Analyse aller übrigen Fotos (D-25).
4. Vorschaubild mit `ContentResolver.loadThumbnail(uri, 512×512)` einmal dekodiert, daraus das 256er-Vorschaubild → `cacheDir/suggest/t-<id>.jpg`. Das Verzeichnis
   wird beim Start geleert, so wie `picked/`.
5. Gesichter, Naturwert und acht Motivwerte erkennt Rust auf dem 512er-Bild (`native_analyse`, Modelle aus den APK-Assets): YuNet liefert
   Gesichtszahl und Fläche des größten Gesichts, die Szenenmodelle Natur- und Motivwerte (keine Personenerkennung).
6. Ergebnisse gehen **in Paketen** (höchstens 200 Bilder, mindestens etwa jede Sekunde) per JNI an Rust: zuerst alle
   MediaStore-Daten, dann EXIF und Erkennung. So erscheinen zeitbasierte Vorschläge sofort und die übrigen laufend danach.

**Öffnen eines Vorschlags:** `open_photos(ids)`. Kotlin kopiert die Originale über denselben Weg wie der Picker
(`cacheDir/picked`, Umwandlung von HEIC/WebP, Verkleinern) und meldet `ImagesPicked`. Ab da läuft alles wie bisher.

## Datenmodell (collage-core, Modul `suggest`)

Ein Foto ist ein `PhotoInfo` (Zeit, Größe, Favorit, Album, GPS, Höhe, Frontkamera, `FaceInfo`, `SceneInfo`, `ColorStats`),
ein Vorschlag eine `Suggestion`. Die Signaturen und Module stehen in [`ARCHITECTURE.md`](ARCHITECTURE.md) („Auto-Collage“).
Alles ist rein und auf dem Host testbar; Schwellen stehen in `SuggestParams::default()`.

## Kriterien

„Lokales Datum“ meint jeweils `taken_utc_ms + utc_offset_min`.

| # | Kriterium | Regel (Standardwerte) | Braucht | Titelbeispiel |
|---|---|---|---|---|
| K1 | **Gleicher Tag** | Gruppe je lokalem Datum, ≥ 4 Bilder | Zeit | „Samstag, 12. Dezember 2026“ |
| K2 | **Ereignis/Zeitraum** | Zeitlich sortiert; eine neue Gruppe beginnt bei einer Lücke > 3 h oder einem Ortssprung > 50 km; Dauer ≤ 14 Tage; ≥ 5 Bilder. Übergreifend über Mitternacht und mehrere Tage | Zeit (+GPS) | „12.–19. Juli 2026“ |
| K3 | **Gleicher Ort** | GPS-Cluster mit Radius 1 km (Haversine, Gitter + Nachbarzellen), ≥ 5 Bilder; ohne „Zuhause“ | GPS | „Gleicher Ort · Juli 2026“ |
| K4 | **An diesem Tag** | Gleicher Tag/Monat wie heute (±1 Tag) in früheren Jahren, ≥ 3 Bilder; je Jahr ein Vorschlag | Zeit | „Heute vor 2 Jahren“ |
| K5 | **Reise** | Eigene Bildung (nicht K2): Fotos mit GPS > 50 km von „Zuhause“, auch über Nächte hinweg. Ende bei einem GPS-Foto näher als 50 km oder an einem Routineort, oder wenn zwischen zwei fernen Fotos mehr als 3 lokale Tage liegen; ebenso, wenn in einer solchen Pause mehr als ein Zwischentag Fotos ohne GPS hat (Tage ganz ohne Fotos stören nicht). Fotos ohne GPS zwischen erstem und letztem fernen Foto gehören dazu. Mindestens 3 ferne GPS-Fotos; innerhalb eines Tages ≥ 8 Bilder, über mehrere Tage ≥ 5; länger als 60 Tage (Umzug, Pendeln) ist keine Reise. **Routineort** (etwa Arbeit, früherer Wohnort): Ort mit Fotos an ≥ 30 Tagen, deren erster und letzter mehr als 60 Tage umspannen, aus allen Fotos bestimmt | GPS | „Reise · 5 Tage · Juli 2026“ |
| K6 | **Immer wieder hier** | K3-Ort mit Bildern an ≥ 3 Tagen und mindestens 2 Besuchen, die ≥ 7 Tage auseinander liegen | GPS | „Immer wieder hier · 4 Besuche“ |
| K7 | **Wochenende** | Sa+So eines Wochenendes (Fr ab 17 Uhr zählt dazu), Bilder an ≥ 2 Tagen, ≥ 6 Bilder | Zeit | „Wochenende 5.–6. Dezember“ |
| K8 | **Monat / Jahreszeit / Jahresrückblick** | Letzter abgeschlossener Monat (≥ 10 Bilder); letzte meteorologische Jahreszeit (Südhalbkugel bei negativer Breite gespiegelt); Jahresrückblick nur vom 1.12. bis 31.1.; Auswahl gleichmäßig über den Zeitraum verteilt | Zeit | „November 2026“, „Sommer 2026“, „Jahresrückblick 2026“ |
| K9 | **Feiertage** | Feiertage aus O4 im Datumsfenster (Silvester 31.12. ab 18 Uhr bis 1.1. 6 Uhr), ≥ 4 Bilder | Zeit | „Weihnachten 2025“ |
| K10 | **In den Bergen** | Motivwert „Berg“ ab 0,90 (nach Sichtprüfung des Besitzers) und bekannte Gesichtsdaten mit 0 Gesichtern oder grösstem Gesicht von höchstens 2 % des Bildes. GPS, Höhe und Zuhause spielen für den Treffer keine Rolle (Phase 10.3, D-01 bis D-04; löst die Höhenregel aus D-32 ab). Gruppiert zuerst je Reise (K5), dann je Ereignis (Zeitblock wie K2), der Rest je Kalendermonat; jede Gruppe ≥ 3 Bilder, kein Bild zweimal innerhalb von K10 | Motiv- und Gesichtsdaten (Höhe nur für den Titel) | „In den Bergen · 2350 m“ (höchste Höhe der Gruppe ab 1000 m), sonst „In den Bergen · 3.–5. Juli 2026“ bzw. „In den Bergen · Juli 2026“ |
| K11 | **Abendstimmung** | Motivwert „Sonnenuntergang“ ab 0,90 (nach Sichtprüfung des Besitzers) **oder** Sonnenhöhe zwischen −4° und +6° (goldene/blaue Stunde, braucht GPS); jedes Bild einmal, keine Gesichtsregel. Gruppiert wie die Motive: je Reise, dann je Ereignis, der Rest je Kalendermonat, ≥ 3 Bilder (Phase 10.3, D-08 bis D-12) | Motivdaten oder GPS + Zeit | „Abendstimmung · 3.–5. Juli 2026“ bzw. „Abendstimmung · Juli 2026“ |
| K12 | **Favoriten** | `IS_FAVORITE`, die neuesten zuerst, ≥ 4 Bilder | MediaStore | „Deine Favoriten“ |
| K13 | **Album/Ordner** | Je Bucket außer Kamera/DCIM und Screenshots, die neuesten Bilder, ≥ 4 Bilder | MediaStore | „WhatsApp Images“ (Bucket-Name) |
| K14 | **Selfies** | Frontkamera laut `LensModel` (selbst gelesen, siehe EXIF oben) **oder**, nur wenn die Kamera unbekannt ist, genau 1 Gesicht mit > 12 % der Bildfläche (eine bekannte andere Kamera ist nie ein Selfie); ≥ 4 Selfies insgesamt. Die Selfies werden nach Zeit sortiert, vom ältesten Bild an in aufeinanderfolgende, überschneidungsfreie Gruppen zu 3–9 Bildern geteilt (Grösse stabil variiert wie bei der Auswahl); ein Rest unter 3 wird durch eine kleinere vorletzte Gruppe aufgefangen. Jede Gruppe wird ganz gezeigt (keine Kürzung, keine Ausrichtungsvorgabe); mehrere Vorschläge je Kriterium, auf dem Start nur einer; Doppelte nur innerhalb von K14 (siehe unten) | EXIF / Gesichter | „Selfies · Juli 2026“, „Selfies · Mai – Juli 2026“, „Selfies · Apr. 2025 – Dez. 2026“ (in der Kriterienliste ohne „Selfies · “) |
| K15 | **Farbthema / Schwarzweiss** | `color_stats` auf dem Vorschaubild. Schwarzweiss bei mittlerer Sättigung < 0,05. Farbthema, wenn ein Farbton-Bereich (12 Bereiche, HSV) > 40 % der gesättigten Pixel hat (Sättigung > 0,25) **und** er mindestens 30 % des ganzen Bildes abdeckt (Anteil an den gesättigten Pixeln × Anteil gesättigter Pixel; sonst zählt eine weisse Zeichnung mit blauen Strichen als „blau“). Gruppe je Bereich, ≥ 6 Bilder | Vorschaubild | „Blautöne“, „Schwarzweiss“ |
| K16 | **Gleiche Ausrichtung** | (a) Regel bei der Auswahl: Innerhalb jeder Gruppe wird eine einheitliche Ausrichtung bevorzugt. (b) Eigener Vorschlag: Hat eine K1/K2-Gruppe mit ≥ 8 Bildern ≥ 4 Hoch- bzw. Querformate, gibt es eine Variante nur damit (Seitenverhältnis-Toleranz ±10 % für quadratisch) | Größe | „Hochformat · 12. Juli“ |
| K17 | **Gruppenfotos** | Mindestens 3 erkannte Gesichter, je mindestens 4 Bilder pro Monat. Gruppen-Selfies zählen auch für K14. Doppelte nur innerhalb von K17 | Gesichter | „Gruppenfotos · Juli 2026“ |
| K18 | **Landschaften** | Naturwert ab 0,60, bekannte Gesichtsdaten mit 0 Gesichtern oder größter Gesichtsfläche von höchstens 2 % des Bildes. Auch Hochformat und kleine Personen. Je mindestens 4 Bilder pro Monat. Vom Besitzer am 22.12.2026 übernommen, ohne Messung mit sortiertem Fotoordner. Doppelte nur innerhalb von K18 | Motiv- und Gesichtsdaten | „Landschaften · Juli 2026“ |
| K19 | **Am Strand** | Motivwert „Strand“ ab 0,90 (nach Sichtprüfung des Besitzers), ohne Gesichtsregel. Gruppiert wie K10 (Reise, Ereignis, Kalendermonat), ≥ 3 Bilder, kein Bild zweimal innerhalb des Kriteriums (Phase 10.3, D-05 bis D-12) | Motivdaten | „Am Strand · 3.–5. Juli 2026“ bzw. „Am Strand · Juli 2026“ |
| K20 | **In der Stadt** | Motivwert „Stadt/Architektur“ ab 0,90 (nach Sichtprüfung des Besitzers), ohne Gesichtsregel. Gruppiert wie K10 (Reise, Ereignis, Kalendermonat), ≥ 3 Bilder, kein Bild zweimal innerhalb des Kriteriums (Phase 10.3, D-05 bis D-12) | Motivdaten | „In der Stadt · 3.–5. Juli 2026“ bzw. „In der Stadt · Juli 2026“ |
| K21 | **Seen & Flüsse** | Motivwert „Gewässer“ ab 0,90 (nach Sichtprüfung des Besitzers), ohne Gesichtsregel. Gruppiert wie K10 (Reise, Ereignis, Kalendermonat), ≥ 3 Bilder, kein Bild zweimal innerhalb des Kriteriums (Phase 10.3, D-05 bis D-12) | Motivdaten | „Seen & Flüsse · 3.–5. Juli 2026“ bzw. „Seen & Flüsse · Juli 2026“ |
| K22 | **Wald & Natur** | Motivwert „Wald“ ab 0,90 (nach Sichtprüfung des Besitzers), ohne Gesichtsregel. Gruppiert wie K10 (Reise, Ereignis, Kalendermonat), ≥ 3 Bilder, kein Bild zweimal innerhalb des Kriteriums (Phase 10.3, D-05 bis D-12) | Motivdaten | „Wald & Natur · 3.–5. Juli 2026“ bzw. „Wald & Natur · Juli 2026“ |
| K23 | **Tiere** | Motivwert „Tiere“ ab 0,80 (nach Rückmeldung des Besitzers), ohne Gesichtsregel. Gruppiert wie K10 (Reise, Ereignis, Kalendermonat), ≥ 3 Bilder, kein Bild zweimal innerhalb des Kriteriums (Phase 10.3, D-05 bis D-12) | Motivdaten | „Tiere · 3.–5. Juli 2026“ bzw. „Tiere · Juli 2026“ |
| K24 | **Essen & Getränke** | Motivwert „Essen“ ab 0,80 (nach Rückmeldung des Besitzers), ohne Gesichtsregel. Gruppiert wie K10 (Reise, Ereignis, Kalendermonat), ≥ 3 Bilder, kein Bild zweimal innerhalb des Kriteriums (Phase 10.3, D-05 bis D-12) | Motivdaten | „Essen & Getränke · 3.–5. Juli 2026“ bzw. „Essen & Getränke · Juli 2026“ |

Präzision und Trefferquote der Motive sind nicht gemessen.

**„Zuhause“** wird aus den Fotos mit Ort der letzten 24 Monate bestimmt. K3-Orte im Umkreis von 5 km (Wohnung, Arbeit) zählen als ein Gebiet.
Ein Gebiet kommt in Frage, wenn es an ≥ 5 Tagen Bilder hat, ≥ 20 % der Tage **mit GPS-Bildern** ausmacht (Tage ohne
GPS zählen nicht mit) und bewohnt wirkt: Erster und letzter Tag umspannen mehr als 60 Tage, oder mindestens 28 Tage
mit mindestens 3 getrennten Besuchen (getrennt durch einen Tag mit GPS-Bild anderswo oder mehr als 3 Tage Pause). So
wird ein einzelner Ferienaufenthalt nicht zum Zuhause. Es gewinnt das Gebiet mit den meisten Tagen; Zuhause ist
darin der Ort mit den meisten Tagen. Nur dieser Ort fällt aus K3 und K6 heraus. Ohne Zuhause entfällt K5. Nach
Scan-Ende, auch bei abgebrochenem Scan, steht eine Logzeile nur mit Anzahlen (`places: home=… gps=… far=… trips=…
altitude=… mountains=… dropped_few=… dropped_long=… dropped_routine=…`).

**Ausgeschlossen** (brauchen ML oder Internet): Personen erkennen, Wetter.

### Für alle Kriterien

- **Serien zusammenfassen:** Bilder < 3 s auseinander bilden eine Serie. Daraus wird ein Bild gewählt: Favorit
  vor mittlerem Bild.
- **Auswahl:** Aus der Gruppe werden 3–9 Bilder gewählt (auch bei Monat, Jahreszeit und Jahr höchstens 9). Die Anzahl
  ist je Vorschlag verschieden und stabil: Sie ergibt sich aus einer kleinen ganzzahligen Mischung von Kriterium und
  ID des neuesten Bildes der Gruppe (kein Zufall, unabhängig von „heute“), nie mehr als die Gruppe hat. Die
  Mindestgrössen der Gruppen (K1: 4, K2: 5, …) bleiben. Favoriten zuerst, dann über die Zeit verteilt (gleich lange
  Abschnitte, je einer pro Bild), einheitliche Ausrichtung bevorzugt (K16a), aber nur, wenn sie die gewählte Anzahl
  füllt (mindestens 4 Bilder). „Bilder hinzufügen“ im Editor bleibt für mehr.
- **Doppelte entfernen:** Überschneiden sich die Bilder zweier Vorschläge zu > 60 % (Jaccard, verglichen wird die
  volle Auswahl von 9 Bildern, nicht die gekürzte Anzahl), bleibt der mit dem
  höheren Score. **Ausnahme** (Besitzer, 22.12.2026): Selfies (K14), Gruppenfotos (K17) und Landschaften (K18)
  werden nur gegen Vorschläge desselben Kriteriums geprüft und verdrängen auch keine Vorschläge anderer Kriterien;
  so bleiben kleine Gruppen neben Tages- oder Ereignisvorschlägen mit denselben Fotos erhalten. Für Reisen (K5) und
  Berge (K10) gilt dieselbe Ausnahme als Umsetzung von D-32 („Reisen und Berge müssen Ergebnisse liefern“), ebenso für die
  übrigen Motive (K11, K19–K24; D-10): Dasselbe Foto darf unter jedem passenden Kriterium erscheinen.
- **Score:** Aktualität (exponentieller Abfall, Halbwertszeit 30 Tage), Bonus für „heute“ (K4, Feiertag gerade
  vorbei), Favoritenanteil, Gruppengröße (gedeckelt). Auf dem Start erscheinen die **2–3 besten**, aus höchstens
  einem Vorschlag je Kriterium. Keine zwei Karten zeigen weitgehend dieselben Fotos (> 60 % Jaccard der gezeigten
  Bilder; ist K5, K10, K11, K14, K17 bis K24 beteiligt, > 60 % der Bilder der kleineren Karte); der nächste passende Vorschlag
  rückt nach. Ohne gute Vorschläge (Score unter der Schwelle) erscheinen weniger oder keine.

## Mini-Vorschau

- Das Layout ist die erste Vorlage aus `templates_for(n)`. Format, Abstand, Rand, Ecken und Hintergrund kommen aus
  den Einstellungen (`AppSettings`). Die Vorschau sieht damit aus wie die Collage, die beim Öffnen entsteht.
- Neu in collage-core ist `render_preview(collage, sources, long_edge) -> RgbaImage`, eine dünne öffentliche Hülle
  um `compose`. Die Quellen sind die 256er-Vorschaubilder aus `cacheDir/suggest/`.
- Die Vorschau hat eine lange Kante von höchstens 360 px und wird in einem kurzlebigen Hintergrund-Thread erzeugt
  (Leitentscheidung 6), höchstens ein Job gleichzeitig, sichtbare zuerst. Fertige Vorschauen hält `AppState`
  im Speicher; im Katalog werden höchstens 60 behalten.

## UI

**Startbildschirm** (mit und ohne erhaltene Collage):

- **Ohne Erlaubnis:** Eine Karte „Collagen aus deiner Galerie vorschlagen“ mit einem Satz zum Datenschutz („Bilder
  bleiben auf dem Gerät“) und dem Knopf „Erlauben“. Bei `DeniedPermanently` heißt er „In den Einstellungen
  erlauben“. „Nicht jetzt“ blendet die Karte aus (Einstellung `suggestions = off`).
- **Ohne Erlaubnis** führt „Erlauben“ bzw. „Vorschläge aktivieren“ immer zuerst zum Erklärbildschirm, nie direkt
  zum Systemfenster.
- **Mit Erlaubnis:** Ein Abschnitt „Vorschläge“ mit 2–3 Karten nebeneinander (Mini-Vorschau, Titel, „n Bilder“)
  und dem Knopf „Mehr Vorschläge“. Während der Analyse zeigen die Karten Platzhalter. Bei `Partial` erscheint der
  Hinweis „Nur ausgewählte Fotos“ mit dem Knopf „Auswahl ändern“.
- Antippen öffnet die große Vorschau (blätterbar); „Als Collage bearbeiten“ öffnet den Editor. Ist schon eine Collage da,
  kommt erst hier die bestehende Rückfrage „Neue Collage“.
- Solange gescannt wird, zeigen Start, Katalog und Kriterien-Raster die Zeile „Fotos werden analysiert … n von m“ mit
  Fortschrittsbalken; gezeigte Startkarten behalten ihren Platz.

**Kriterienkatalog** (neuer Bildschirm, Zurück führt zum Start):

- Ein Kachelraster aller Kriterien mit Vorschaubild, Name und der Zahl der Vorschläge. Kriterien ohne Vorschläge stehen
  ausgegraut am Schluss, mit dem Grund („Keine Ortsdaten“, „Keine Favoriten“, „Keine Motivdaten“).
- Wer ein Kriterium wählt, sieht dessen Vorschläge als Raster aus Mini-Vorschauen, neueste zuerst. Antippen öffnet die große Vorschau.

**Erklärbildschirm `PermissionExplainer`** (neue Komponente, `Screen::Explain(Permission)`): vor dem Fotozugriff und
für die Ortsdaten, Inhalt siehe „Zustimmungen“. Zurück entspricht „Nicht jetzt“. Die Texte stehen in `texts.slint`.
Der Ortsdaten-Bildschirm erscheint einmal direkt nach erteiltem Fotozugriff und danach nur auf Wunsch aus dem
Katalog oder den Einstellungen.

**Einstellungen:** Die Schalter „Vorschläge anzeigen“ und „Ortsdaten nutzen“ werden in `settings.txt` gespeichert.
Ausschalten der Vorschläge stoppt den Scan und leert `cacheDir/suggest/`; ausschalten der Ortsdaten verwirft alle
GPS-Werte.

## Architektur-Änderungen

- **`Platform` und Events:** siehe [`ARCHITECTURE.md`](ARCHITECTURE.md) („Plattform-Schnittstelle“).
- **Desktop:** `cargo run -p dimuli-app -- --gallery <ordner>` liest JPEG/PNG im Ordner. Die Zeit kommt aus
  dem Datei-Änderungsdatum, es gibt kein GPS und keine Favoriten (siehe O2). Gesichter, Motive und Frontkamera erkennt
  der Desktop wie Android. Die Vorschaubilder verkleinert Rust selbst. Die Erlaubnis gilt immer als `Granted`.
- **`AppState`:** `gallery: GalleryState { access, photos, scanning, suggestions, previews }` und die neuen
  Bildschirme `Screen::Catalog` bzw. `Screen::CatalogCriterion(Criterion)`. `suggest()` läuft nach jedem
  `GalleryBatch` neu im Hintergrund-Thread, entprellt auf 300 ms.
- **ARCHITECTURE.md:** Leitentscheidung „keine Berechtigungen“ anpassen, ebenso Plattform-Schnittstelle, Module und
  Bildschirme.
- **STORE_PLAN.md:** Berechtigungen und Datenschutzangaben anpassen; Risiko der Ablehnung (O1) vermerken.

## Umsetzung (Subtasks für `rust-coder`, einzeln)

- [x] **A1** `collage-core::suggest`: Datenmodell, Hilfsfunktionen (Haversine, Gitter-Cluster, `easter_sunday`,
  `sun_elevation_deg`, `color_stats`), Serien zusammenfassen, Auswahl, Doppelte entfernen, Score.
  Tests mit synthetischen Daten.
- [x] **A2** Kriterien K1–K4, K7–K9, K12, K13 und K16 (ohne GPS und Bildanalyse) samt Tests.
- [x] **A3** Kriterien K3, K5, K6, K10 und K11 (GPS) sowie K14, K15 und K17 (Bildanalyse) samt Tests
  (Grenzfälle: kein GPS, Datumsgrenze, Zeitzonenwechsel auf Reisen, Südhalbkugel).
- [x] **A4** `render_preview` in collage-core samt Pixeltest.
- [x] **A5** Plattform-Trait, Events und Desktop-Implementierung (`--gallery`).
- [x] **A6** `AppState`/Controller: Galeriezustand, beide Zustimmungen (Ortsdaten-Dialog, Einstellung, Widerruf
  verwirft GPS), Hintergrund-Jobs (`suggest`, Vorschauen) und Öffnen inkl.
  Rückfrage. Zustandstests.
- [x] **A7** UI: Abschnitt auf dem Start, Erlaubnis-Karte, Erklärbildschirm `PermissionExplainer` (beide Varianten,
  inkl. „dauerhaft abgelehnt“), Katalog, Kriterien-Raster, Einstellungsschalter
  (Desktop zuerst).
- [x] **A8** Android: Manifest, Erlaubnis-Ablauf inkl. Teilzugriff und `onResume`-Prüfung, GPS nur mit
  Ortsdaten-Zustimmung (`setRequireOriginal` nur dann), MediaStore-Scan, EXIF,
  Vorschaubilder, `FaceDetector` (in Phase 10.2 ersetzt), JNI-Pakete (`native_events.rs` testbar halten) und `openPhotos`.
- [x] **A9** `check-apk.sh` (genau drei erlaubte Berechtigungen), Doku (ARCHITECTURE, PLAN,
  STORE_PLAN).
- [ ] **A10** Messung im Emulator mit 3000 Testbildern (per `adb push` + Media-Scan, mit EXIF-GPS). Ziele: erste
  Vorschläge < 2 s, voller Scan < 30 s, `VmHWM` < 400 MB, kein ANR. Danach Gerätetest; `code-reviewer` ausführen.
  **Stand:** Messung erledigt (voller Scan 29–35 s, knapp über dem Ziel, vom Besitzer akzeptiert; alle anderen Ziele erfüllt), Review erledigt,
  Gerätetest beim Besitzer.

**Phase 10.2 (Meilenstein 15):** Erkennung mit `tract` in Rust statt `FaceDetector`, K17 geteilt in Gruppenfotos und
Landschaften, gespeicherte Ergebnisse mit Zustimmung und Löschung, Fortschrittszeile, große Vorschau. Zahlen und Stand stehen
in [`PLAN.md`](PLAN.md) (Meilenstein 15).

## Verifikation

- `cargo test --workspace`: jedes Kriterium mit eigenem Test (positiv, Schwelle knapp verfehlt, fehlende Daten).
- Desktop: `cargo run -p dimuli-app -- --gallery testdaten/`, Start und Katalog prüfen.
- Emulator: Erlaubnis erteilen, ablehnen, dauerhaft ablehnen, Teilzugriff (API 36/37) und Entzug in den
  Systemeinstellungen während die App läuft; `check-apk.sh`; `smoke.sh`.
- Erklärbildschirm: Das Systemfenster erscheint nie ohne vorheriges „Weiter“; „Nicht jetzt“ und Zurück lösen keine
  Abfrage aus (Zustandstest + Emulator); „dauerhaft abgelehnt“ zeigt den Einstellungs-Knopf.
- Ortsdaten: „Nein danke“ ergibt keine GPS-Werte im Log/Zustand und keine Ort-Kriterien; später erlauben liest GPS
  nach; Widerruf in den Einstellungen entfernt Ort-Vorschläge sofort. Zustandstests für alle drei Fälle.
- Gespeicherte Ergebnisse: vor der Zustimmung keine Datei; Neustart ohne erneute Analyse; Schalter und Entzug löschen die
  Dateien; nach einem Scan mit Teilzugriff fehlen abgewählte Fotos (Tests mit echten Dateien).
- Große Vorschau: Blättern, „Als Collage bearbeiten“ und Zurück führt in die Vorschau bzw. zur Liste.
- Fortschrittszeile: während des Scans auf Start, Katalog und Kriterien-Raster, danach weg.

## Risiken

- **Play-Store-Ablehnung** (O1). Am größten; betrifft nur die Store-Verteilung.
- **Laufzeit/Akku** bei großen Galerien: Die ganze Bibliothek wird analysiert (einmalig, auf dem OnePlus 9 Pro rund
  9,5 min für 8397 ältere Fotos). Zuerst kommt das Analysefenster, Ergebnisse in Paketen, Abbruch beim Wechsel in den
  Hintergrund.
- **Unzuverlässige Daten:** Selfie-Erkennung per `LensModel` unterscheidet sich je nach Hersteller; die Regel „genau ein
  großes Gesicht“ trifft auch Zeichnungen oder ein Rad. Präzision und Trefferquote der Erkennung sind nicht gemessen (D-20).
  Kriterien, die im Test schlecht abschneiden, werden im Katalog versteckt statt gelöscht.
- **Größe und Speicher:** Modelle und Laufzeit vergrößern das Release-APK um rund 36 MB; der Spitzenspeicher mit großer
  Vorschau während des ersten Scans ist nicht gemessen. Einmal wurden 462 MB gemessen (Grenze 400 MB, Ursache offen).
- **Datenschutz:** GPS nur nach eigener Zustimmung; Analyse-Ergebnisse und GPS werden nur nach Zustimmung und nur im
  App-Speicher abgelegt, sind jederzeit löschbar und werden nie versendet. Der Text der
  Erlaubnis-Karte sagt das.
