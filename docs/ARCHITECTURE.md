# Architektur

Bewusst minimal: zwei Crates, ein Zustand, ein Datenfluss. Neue Schichten oder Muster nur, wenn ein konkretes
Problem sie verlangt.

## Überblick

```
┌──────────────────────────── dimuli-app ────────────────────────────┐
│                                                                    │
│   ui/*.slint  ──callbacks──▶  Controller  ──mutiert──▶  AppState   │
│       ▲                          │    ▲                    │       │
│       └───── View-Models ◀───────┘    │                    │       │
│                                       │ PlatformEvent      │       │
│   platform/ (Android | Desktop) ──────┘                    │       │
│        ▲  pick / save / share                              │       │
└────────┼───────────────────────────────────────────────────┼───────┘
         │                                                   ▼
   Kotlin-Activity                                  collage-core (reine Logik)
   (Photo Picker, Umwandlung HEIC/WebP,             Layout, Geometrie, Zuschnitt, Filter,
    MediaStore, Teilen, Edge-to-Edge, Zurück-Geste) Export-Renderer
```

## Leitentscheidungen

| # | Entscheidung | Grund |
|---|---|---|
| 1 | **Ein Zustand** (`AppState`) im UI-Thread, nur der Controller verändert ihn | Keine Synchronisation, ein Ort für die Wahrheit |
| 2 | **Einbahn-Datenfluss:** Event → Controller → Core → View-Models → UI | Nachvollziehbar, UI bleibt dumm |
| 3 | Core rechnet in **Collage-Einheiten** (1.0 = Collage-Breite) | Gleiche Logik für Bildschirm und Export, unabhängig von Pixelgrößen; Abstände sind in x und y gleich groß |
| 4 | **Eine Zuschnitt- und eine Filterfunktion** für Vorschau *und* Export (Filter nach dem Verkleinern: `apply_adjustments`) | Export sieht garantiert aus wie die Vorschau; Presets sind nur Reglerwerte, es gibt keinen presetspezifischen Pixelcode |
| 5 | Layout als **Binärbaum aus Splits** | Jede Trennlinie = ein `ratio`; Vorlagen und Ziehen werden trivial |
| 6 | Hintergrundarbeit nur in **kurzlebigen Threads** mit eigenen Daten | Kein Shared State, kein Async-Runtime nötig |
| 7 | Plattform hinter **einem Trait** + Ergebnis als `PlatformEvent` | Desktop zum Entwickeln, Android nur als dünne Hülle |
| 8 | Collagen werden in v1 nicht gespeichert; gespeichert werden nur Einstellungen und, nach Zustimmung, die Ergebnisse der Galerie-Analyse (D-16) | Collage lebt nur während der Sitzung; die Analyse muss nicht bei jedem Start neu laufen |
| 9 | **Genau drei Medien-Berechtigungen, nur auf Wunsch** (D-20): `READ_MEDIA_IMAGES`, `READ_MEDIA_VISUAL_USER_SELECTED`, `ACCESS_MEDIA_LOCATION`. Das Systemfenster kommt erst nach dem eigenen Erklärbildschirm, GPS wird erst nach einer zweiten Zustimmung gelesen. `INTERNET` kommt dazu nur für die optionalen Ortsdatenpakete (seit Phase 10.4, ohne Laufzeit-Abfrage) | Auto-Collage braucht die Galerie; ohne Erlaubnis funktioniert alles andere weiter (Photo Picker, MediaStore). `check-apk.sh` prüft die genaue Menge |

## collage-core

Reine Rust-Logik ohne UI- oder Plattformabhängigkeit. Module:

| Modul | Inhalt |
|---|---|
| `geometry` | `Size`, `Vec2`, `Rect` (Collage-Einheiten, `f32`) |
| `layout` | `LayoutNode`, `Split`, Zellrechtecke berechnen, Trennlinien finden und ziehen (abstandsbewusst: gleiche `ratio`s ergeben gleich große Felder); `max_cells_per_line` (Felder in der vollsten Zeile/Spalte) |
| `templates` | Vorlagen je Bildanzahl: für 1–9 unverändert (ausgewogene Raster plus „großes Bild links/oben“ für 3–5), ab 10 Bildern nur gleichmäßige Raster aus den zwei ausgewogensten Zeilenzahlen, höchstens 6 Vorlagen |
| `collage` | `Collage` (Gesamtmodell) und alle Bearbeitungsoperationen; `effective_style` (Stil für Geometrie, Vorschau und Export) |
| `crop` | Zuschnitt: aus Bildgröße, Zellgröße und `CellTransform` das sichtbare Quellrechteck |
| `decode` | `decode_unoriented(path)` (Dekodieren mit Limits `DECODE_MAX_*`, liefert Bild + EXIF-Orientierung) und `decode_image(path)` (zusätzlich orientiert); geteilt von Export und App-Vorschau |
| `render` | Export: `compose` (Bilder einzeln über `decode_unoriented` dekodieren, den `placements()`-Crop in gespeicherte Pixel zurückrechnen, ohne Kopie als View direkt auf Zellgröße verkleinern und erst die kleine Zelle orientieren – Spitzenspeicher ≈ dekodiertes Bild + Zelle; 16-Bit/Float/Graustufen+Alpha brauchen zusätzlich eine 8-Bit-RGBA-Kopie des sichtbaren Ausschnitts; Quellen mit Alpha werden premultipliziert skaliert, damit keine Farbsäume entstehen; Eckenradius per antialiasierter Abdeckungsmaske, Kantenrundung der Pixelrechtecke ohne Lücken) und `render` (JPEG-Kodierung); `ExportOptions { long_edge, jpeg_quality }` wird geklemmt (`1..=MAX_EXPORT_LONG_EDGE` = 6000, Qualität 1–100); Hintergrund mit Alpha wird über Weiß gemischt; jede Zelle wird vor dem Einblenden mit `apply_adjustments` gefiltert (Filterfunktion der Vorschau, `detail_px_for_crop` für den Klarheitsradius), der Hintergrund nie |
| `filter` | `Adjustments` (9 Regler als `i8`, 0 = neutral; Verblassen 0–100, sonst −100–100), `FilterSlider` (Reihenfolge der Regler im Panel), 8 `Preset`s als reine Reglerwerte (`Preset::adjustments`, `Adjustments::scaled` für die Stärke), `FilterLuts` (aus den Reglern einmal berechnet), `apply_adjustments` (Ton-LUT für Helligkeit/Kontrast/Lichter/Schatten, Sättigung, Weißabgleich und Verblassen als LUT, Klarheit als Luma-Unschärfemaske mit bildrelativem Radius; neutrale Regler lassen alle Pixel unberührt), `detail_px_for_crop` |
| `exif` | `front_camera(head)`: liest den Objektivnamen (`LensModel`, 0xA434) aus den ersten `EXIF_HEAD_BYTES` (128 KB) einer JPEG-, PNG- oder HEIC-Datei bzw. aus einem EXIF-Block und meldet Frontkamera ja/nein oder unbekannt (kein Name, Name ohne Richtungsangabe, keine oder beschädigte Daten; kein Rückfall auf den Hersteller). Genutzt von Android (`native_front_camera`), Desktop und Vergleichsprogramm |
| `suggest` | Auto-Collage: aus Foto-Metadaten (`PhotoInfo`) Vorschläge bilden, siehe unten |
| `error` | `CoreError` (`thiserror`) |

### Auto-Collage (`suggest`)

`suggest(photos, today, params) -> Vec<Suggestion>` ist reine Logik ohne Uhr und ohne Zufall: gleiche Galerie und gleicher Tag ergeben
dieselben Vorschläge. Eingabe ist je Foto ein `PhotoInfo` (Zeit in UTC samt Zeitzonen-Abstand, Größe, Favorit, Album, optional GPS, Höhe, Frontkamera,
Gesichter `FaceInfo { count, largest_area }`, Motiv `SceneInfo { nature, mountain, beach, city, water, forest, animal, food, sunset }` mit neun Werten 0–1 (`scores`/`from_scores` in dieser Reihenfolge), Farbwerte), Ausgabe je Vorschlag `Suggestion { criterion, title, photos, group_size, score, newest_utc_ms }`. `title` ist ein
`SuggestionTitle` ohne Text; die deutschen Titel entstehen in `texts.rs`. Alle Schwellen stehen in `SuggestParams`, `hidden` blendet Kriterien aus.

| Untermodul | Kriterien bzw. Aufgabe |
|---|---|
| `date`, `geo`, `color` | Datum ohne Crate, Haversine, Gitter-Cluster, Sonnenhöhe, `color_stats` |
| `time` | K1 Gleicher Tag, K2 Ereignis, K4 An diesem Tag, K7 Wochenende, K8 Monat/Jahreszeit/Jahr, K16 Ausrichtung |
| `home` | Orte (Cluster), Zuhause-Gebiet und Routineorte aus den GPS-Daten |
| `place` | K3 Gleicher Ort, K6 Immer wieder hier (brauchen GPS); `is_golden_light`, die Sonnenhöhen-Regel für K11 |
| `trip` | K5 Reise (eigene Bildung über Nächte hinweg), `place_diagnostics` (nur Anzahlen, für das Log) |
| `holiday`, `library` | K9 Schweizer Feiertage (D-27); K12 Favoriten, K13 Alben |
| `analysis` | K14 Selfies, K15 Farbthema/Schwarzweiss, K17 Gruppenfotos, K18 Landschaften, K10 In den Bergen, K11 Abendstimmung, K19–K24 (Motivgruppen); `is_selfie`, `is_group_photo`, `is_landscape` |
| `select` | gemeinsame Regeln: Serien zusammenfassen, 3–9 Fotos wählen, Score, Doppelte entfernen, `pick_for_start`, `fill_start` |

- **Anzahl:** 3–9 Fotos, stabil aus Kriterium und neuestem Foto abgeleitet (`target_size`). Selfies werden stattdessen in mehrere
  überschneidungsfreie Vorschläge geteilt, die unverändert übernommen werden (`Group.whole`).
- **Doppelte:** verglichen wird die volle Auswahl (9), nicht die gekürzte. K5, die Motive (K10, K11, K19–K24), K14, Gruppenfotos und Landschaften nur innerhalb
  des eigenen Kriteriums, der Katalog kann also dieselben Fotos unter mehreren Kriterien führen (gleiche Fotos teilen
  Kartenschlüssel und Vorschau). `pick_for_start` und `fill_start` verhindern überlappende Startkarten selbst.
- **Motivgruppen (K10, K11, K19–K24):** Treffer ist der Motivwert ab `motif_thresholds` (0,90, Tiere und Essen & Getränke 0,80, nach Sichtprüfung gewählt, nicht gemessen; endlich und in 0–1,
  fehlende Werte zählen nicht). Nur Berge (K10) verlangen zusätzlich, dass kein grosses Gesicht zu sehen ist; Abendstimmung
  (K11) zählt auch Fotos mit Sonne um den Horizont (`is_golden_light`, braucht GPS). `motif_groups`
  gruppiert je Kriterium erst je Reise, dann je Ereignis, den Rest je Kalendermonat, jeweils ab `motif_min` (3) Fotos und ohne
  Doppelte innerhalb des Kriteriums. `Criterion::is_motif` kennzeichnet diese Kriterien; keines ist ein `needs_location`-Kriterium.
  `uses_location` entscheidet, welche Vorschläge beim Widerruf der Ortsfreigabe sofort verworfen und aus den bereinigten Fotos
  neu gerechnet werden: Orts-Kriterien, Motive, Ereignisse und Ausrichtung (Ortssprünge trennen Ereignisse) sowie
  Monat/Jahreszeit/Jahr (Jahreszeit südlich gespiegelt). Auch die grosse Vorschau mit ihrer kopierten Liste wird dabei
  geschlossen. Eine Ablehnung ohne je aktive Freigabe und ohne gehaltene Ortsdaten (`holds_location_data`) verwirft nichts.
  Ab `mountain_title_altitude_m` (1000 m) steht bei Bergen die Höhe im Titel, in der Kriterienliste zusammen mit dem Zeitraum.
- **Gruppenfotos (K17):** ab 3 erkannten Gesichtern (`group_faces`), je mindestens 4 Fotos im Monat.
- **Landschaften (K18):** Naturwert ab 0,60 (`landscape_nature`) und grösstes Gesicht höchstens 2 % des Bildes
  (`landscape_max_face_area`), je mindestens 4 Fotos im Monat. Unbekannte Gesichts- oder Motivwerte zählen nicht.
- **Selfies (K14):** Frontkamera oder, nur bei unbekannter Kamera, genau ein Gesicht über 12 % der Bildfläche (`selfie_face_area`).
- **Ruhige Startkarten (D-27 der Phase 10.2):** Solange gescannt wird bzw. danach noch Farbwerte fehlen
  (`GalleryState::hold_start`), behalten gezeigte Karten ihren Platz; `fill_start` füllt nur freie Plätze, ohne ein Kriterium
  zu verdoppeln oder dieselben Fotos erneut zu zeigen. Erst danach wählt `pick_for_start` neu. Karten mit verschwundenen
  Fotos oder entzogenen Orten fallen sofort heraus.
- `render_preview(collage, sources, long_edge)` (Modul `render`) rendert die Mini-Vorschau mit derselben `compose`-Funktion wie der Export.
- `render_preview_from(collage, long_edge, load)` rendert dieselbe Komposition aus schon dekodierten, aufrechten Bildern im Speicher (große Vorschau).

### Datenmodell

```rust
pub struct Collage {
    aspect: AspectRatio,              // 8 Formate, siehe `AspectRatio::ALL`
    style: Style,                     // spacing, padding, corner_radius, background: Rgba
    adjustments: Adjustments,         // 9 Filterregler für alle Bilder; Hintergrund und Abstände bleiben unberührt
    layout: LayoutNode,
    cells: Vec<Cell>,                 // index = CellId; Felder privat, Zugriff über Methoden
}

pub enum LayoutNode {
    Cell(CellId),
    Split(Box<Split>),                // Split { dir: SplitDir, ratio: f32, first, second }
}

pub struct Cell {
    pub image: ImageMeta,             // jedes Feld hat genau ein Bild
    pub transform: CellTransform,
}

pub struct CellTransform {
    zoom: f32,                        // 1.0..=MAX_ZOOM; 1.0 = Bild füllt Feld genau ("cover")
    center: Vec2,                     // Mitte des sichtbaren Ausschnitts in Bildkoordinaten (0..1);
                                      // bleibt bei Größenänderung des Felds sinnvoll
}
```

Der Core kennt Bilder nur als `ImageId` + Pixelgröße (`ImageMeta { id, width, height }`), nie als Pixeldaten –
außer in `decode` und `render`, die Dateipfade (`ImageSource { id, path }`) bekommen.

### Wichtigste Operationen

```rust
impl Collage {
    pub fn new(images: &[ImageMeta], template: &Template) -> Result<Self, CoreError>;
    pub fn apply_template(&mut self, template: &Template) -> Result<(), CoreError>; // Bilder bleiben erhalten
    pub fn placements(&self) -> Vec<CellPlacement>;   // je Feld: Rechteck + Bildausschnitt (für UI und Export)
    pub fn dividers(&self) -> Vec<Divider>;           // Ziehflächen für die UI
    pub fn drag_divider(&mut self, id: DividerId, delta: Vec2) -> Result<(), CoreError>; // klemmt auf Mindestgröße
    pub fn pan(&mut self, cell: CellId, delta: Vec2) -> Result<(), CoreError>;
    pub fn zoom(&mut self, cell: CellId, factor: f32, focus: Vec2) -> Result<(), CoreError>;
    pub fn swap(&mut self, a: CellId, b: CellId) -> Result<(), CoreError>;
    pub fn set_aspect(&mut self, aspect: AspectRatio);
    pub fn set_style(&mut self, style: Style);       // klemmt auf gültige Werte
    pub fn effective_style(&self) -> Style;          // Stil für Geometrie, Vorschau und Export; style() bleibt der gespeicherte Wert
    pub fn cell_at(&self, point: Vec2) -> Option<CellId>; // Hit-Test für Tauschen
    pub fn adjustments(&self) -> Adjustments;
    pub fn set_adjustments(&mut self, adjustments: Adjustments); // klemmt auf die Reglerbereiche; Vorlagen- und Formatwechsel behalten sie
}

pub fn source_crop(image: Size, cell: Size, t: CellTransform) -> Rect; // crop-Modul
pub fn render(collage: &Collage, sources: &[ImageSource], opts: ExportOptions) -> Result<Vec<u8>, CoreError>;

// filter-Modul: dieselbe Funktion filtert Vorschau, Vorschaubilder der Presets und Export-Zellen (RGBA8 in place;
// `detail_px` = kurze Kante des ganzen Bildes in Pixeln der Puffer-Auflösung, Grundlage des Klarheitsradius)
pub fn apply_adjustments(rgba: &mut [u8], width: u32, height: u32, luts: &FilterLuts, detail_px: f32) -> Result<(), CoreError>;
```

## dimuli-app

| Datei | Aufgabe |
|---|---|
| `lib.rs` | `run(platform)`: UI erstellen, Controller verdrahten; öffentlich sind nur `run` und `platform` |
| `main.rs` | Desktop-Einstieg: `run(DesktopPlatform)`; wählt standardmäßig winit mit Software-Renderer (WSLg-OpenGL-Problem), `SLINT_BACKEND` überschreibt das |
| `state.rs` | `AppState { screen, collage, images, busy: Option<Busy> (Laden, Export, `Picking`: Bildauswahl offen, unsichtbar; `Copying`: Kotlin kopiert, `Decoding`: Rust dekodiert; beide unsichtbar, Overlay erst nach 250 ms als `CopyingShown` bzw. `Loading`; `Saving`: sichtbar, Galerie-Speichern bis zur `Saved`-Antwort, gilt für „Speichern“ und „Speichern und teilen“), message, templates, canvas_area, canvas, confirm_new_collage, confirm_share, gesture, share_supported }` samt allen Zustandsübergängen (Gesten-Zustandsmaschine `Gesture`, Laden, Export, Zurück, Stil, Filter); Meldungen haben eine Art (Fehler/Hinweis/Erfolg) und eine Sequenznummer; `canvas` wird aus `canvas_area` und dem Collage-Format berechnet; Filterzustand: `filter_choice` (`FilterChoice`: Preset oder `Custom`), `filter_intensity` (Stärke 0–100 %), `comparing` (Vorher gedrückt) und `filter_seq` (zählt Reglerwechsel; gefilterte Vorschauen merken sich ihre Nummer), dazu die Übergänge `select_filter_preset`, `set_filter_intensity`, `set_filter_slider`, `reset_filter_slider`, `set_comparing` sowie `begin_filter`/`finish_filter` und `begin_thumbnails`/`finish_thumbnails` (je höchstens ein Job gleichzeitig); Auswahl bleibt erhalten: Zurück behält die Collage (`collage_open` speist den Neustart-Merker), `resume_editing`, `request_new_collage`/`confirm_new_collage` (wirkt nur bei offener Rückfrage), `remove_image` (nach Zellenreihenfolge), Anhängen über `begin_loading`/`finish_loading` mit `LoadRequest` (neue Pfade, Kürzung, Vorschau-Kante, `reload` der zu verkleinernden Bilder) und `remaining_slots`; der Ausgang `take_discarded` liefert die nicht mehr benutzten Cache-Pfade, die der Controller der Plattform zum Vergessen gibt; `apply_reloads` macht laufende Filter-Ergebnisse veraltet; reines Rust, ohne Fenster testbar |
| `images.rs` | Laden im Hintergrund-Thread (Dekodieren über `collage_core::decode_unoriented`, danach Vorschau ≤ `preview_max_edge(n)` verkleinern und orientieren, mit nur einer Kopie des Pixelpuffers; Fehler sind `CoreError`); `ImageStore`: `ImageId → { path, preview: slint::Image, preview_size }`, `sources(&Collage)` liefert die `ImageSource`s für den Export; zusätzlich je Bild die ungefilterte Quelle (`source`, geteilter Pixelpuffer, bleibt die einzige Quelle) und, nur solange ein Filter aktiv ist, die gefilterte Vorschau (`filtered` samt `filtered_seq`; `shown(comparing)` wählt die angezeigte); `filter_preview` (filtert eine Kopie der Quelle mit `apply_adjustments`, Klarheitsradius aus der kurzen Bildkante), `preset_thumbnails` (alle 8 Presets auf dem mittigen Quadrat des ersten Bildes, höchstens `PRESET_THUMB_PX` groß), `next_to_filter` (wählt das am längsten nicht gefilterte Bild); `remove` (Bild samt Vorschau und Vorschaubildern entfernen, liefert den Pfad), `replace_preview` (neue Vorschau, gefilterte Kopie wird zurückgesetzt) und `previews_over_budget` (welche Vorschauen die Kante `preview_max_edge(n)` überschreiten) |
| `controller.rs` | Dünn: verbindet UI-Callbacks und `PlatformEvent`s mit `AppState`-Übergängen und stößt danach `refresh` an; `post()` bringt Aktionen aus anderen Threads in den UI-Thread (Controller per `thread_local` auffindbar); `update_gesture` aktualisiert bei Gesten nur die betroffenen Zeilen; ein `Timer` blendet Erfolgsmeldungen aus; in `refresh` leert der Controller den Ausgang `take_discarded` und ruft `platform.forget_images` (ohne gehaltenen State-Borrow); der Picker wird mit den freien Plätzen geöffnet; nach jedem `update` startet `schedule_filter` (Thread `filter`) bzw. `schedule_thumbnails` (Thread `thumbnails`) den nächsten Hintergrund-Job, falls einer fällig ist (`catch_unwind`, Ergebnis per `post`) |
| `view.rs` | Reine Umrechnung Collage-Einheiten ↔ Pixel (1.0 = Canvas-Breite in px), `source-clip-*`, Trennlinien-Touchflächen (≥ 48 px), Wheel-Zoom; `fit_canvas` (größte Canvas mit Collage-Format in der verfügbaren Fläche, ungültige Werte ergeben 0); Gesten-Schnellpfad (bei geänderter Meldung oder anderem Bildschirm voller Refresh); `Models::snapshot/apply` schreibt `CellView`/`DividerView`/`TemplateView` und die Filter-Models (`FilterSliderView` der 9 Regler, Preset-Namen und -Vorschaubilder) in die Slint-Models (nur geänderte Zeilen); `selection_images` liefert die ungefilterten Vorschauen der erhaltenen Auswahl (Modell der Übersicht auf dem Start, ein Eintrag je Zelle) und `can_add_images` sperrt „Bilder hinzufügen“ bei 36 Bildern; `cell_views` nimmt je Feld das gefilterte Vorschaubild, bei gehaltenem „Vorher“ (`comparing`) oder ohne aktiven Filter das ungefilterte |
| `licenses.rs` | Lizenzhinweise der Info-Seite: bettet `licenses/rust-crates.txt` (generiert) und `licenses/other-components.txt` (von Hand) per `include_str!` ein und parst sie (`parse`, panikfrei) zu `LicenseEntry { name, packages, text }`; `Models::ensure_licenses` (view.rs) setzt sie lazy als Modell an `Backend.licenses`, sobald der Info-Bildschirm geöffnet wird (`on_about_requested` in controller.rs); `Models::attach` setzt nur Version (`build_info::version`) und Lizenz-ID |
| `build_info.rs` | Versionstext für Info-Bildschirm und Start-Log: `CARGO_PKG_VERSION` plus Commit, den `build.rs` als `DIMULI_GIT_COMMIT` einbettet (7 Zeichen, `-dirty` bei Änderungen an getrackten Build-Eingaben, leer ohne Git/Repo); `buildRust` führt denselben Stand als Task-Input |
| `settings.rs` | `AppSettings` (Standardwerte des Benutzers, `Default` = Werkseinstellung): Format, Abstand, Rand, Ecken, Hintergrund (Preset-Index oder eigene Farbe), Export-Langkante (`EXPORT_SIZE_PRESETS` 2000/3000/4000/6000 px) und JPEG-Qualität (`JPEG_QUALITY_PRESETS` 75/85/95 plus „Eigene“ 25–100 in 1er-Schritten, `set_jpeg_quality`); Setter liefern „geändert“ (= Speichern nötig); `to_text`/`parse` (tolerant, nie Fehler); `load`/`save` (atomar: Temp-Datei + `rename`); Details siehe „Einstellungen“ unten |
| `recognition/` | Lokale Bilderkennung (tract: Gesichter mit YuNet, Naturwert mit den Szenenmodellen) ohne UI und Plattform-I/O, auch vom Vergleichsprogramm `tools/recognition-bench` eingebunden: `Recognizer::load` liest `manifest.tsv` und die Modelle über eine Lesefunktion der Plattform, `analyse` nimmt RGBA-Pixel (Kante höchstens 512 px); Gesichter und Motiv sind unabhängig voneinander „unbekannt“, als analysiert gilt ein Foto nur mit beidem. Fehlen oder scheitern die Szenenmodelle beim Laden, bleiben die Gesichter (`scene_load_error`); den ersten Fehlschlag einer Analyse holt die Plattform mit `take_failure` ab und loggt ihn. `scenes.rs`: die Rollen im Manifest wählen die Variante (Kaskade, nur MobileNetV4, nur TinyCLIP); in der Kaskade läuft das grosse Modell erst ab dem Vorfilterwert `SCENE_PREFILTER` (0,200), sonst ist der Naturwert 0. `SceneModels::scores` liefert den Naturwert und acht Motivwerte (Berg, Strand, Stadt, Gewässer, Wald, Tiere, Essen, Sonnenuntergang) aus derselben Bildeinbettung; in der Kaskade läuft das grosse Modell dafür für jedes Foto (der Vorfilter begrenzt nur den Naturwert), `large_runs` zählt diese Aufrufe. Nur mit MobileNetV4 bleibt das Motiv unbekannt. Jede Änderung an Vorverarbeitung oder Schwellen erhöht `RECOGNITION_VERSION` |
| `gallery.rs` | Auto-Collage-Zustand `GalleryState` (Zugriff, Fotos, Vorschläge, Start-Auswahl, Vorschauen, Scan- und Job-Merker), Einwilligungsmodell (`GalleryConsent`, `classify_access`), `GalleryCommand`s für die Plattform und die reinen Job-Funktionen `run_suggest`, `run_analyze`, `run_preview`. Die Übergänge stehen in `state.rs` (`gallery_*`, `begin_*`/`finish_*`), die Threads startet `controller.rs` |
| `large_preview.rs` | Scharfe Bilder der großen Vorschau: `LargeCache` (höchstens gezeigter Vorschlag und Nachbarn), ein Ladeauftrag zugleich (`LargeCommand`), `run_large` komponiert im Thread `large-preview`. Die Übergänge stehen in `state/preview.rs`, das View-Modell in `view/preview.rs`, die Anbindung in `controller/large.rs` |
| `analysis_cache.rs` | `AnalysisCache`: Analyse- und Ortsergebnisse im Speicher, je Foto-ID mit Änderungsstempel und Größe; welche Fotos als bekannt gelten (`known`), welche Ergebnisse gespeichert werden (`complete_results`), Aufräumen nach einem vollständigen Scan (`retain`) |
| `analysis_store.rs` | Versioniertes Speicherformat für Analyse- (`analysis.bin`) und Ortsergebnisse (`locations.bin`) mit einem Schreib-Thread (`StoreHandle`) und `model_key`; Löschen entwertet ältere Schreib- und Ladeaufträge und entfernt auch die Temp-Datei. Siehe „Speicher der Analyse“ |
| `place_data.rs` | Liest die kompakten Ortsverzeichnisse (`DPL1`, begrenzt und geprüft); `Lookup` benennt die Standortgruppen eines Vorschlagslaufs aus den installierten Paketen |
| `place_packages.rs` | Länderpakete im App-Speicher: Katalog, Inventar, Auswahlen (Welt, Kontinent, Land), Auftragsschleife für Laden und Löschen, Aufräumen; `place_packages/transfer.rs`: Fehlerursachen, Abbruch, Zeitlimit und der Rahmen aus Kotlin |
| `atomic_file.rs` | Atomares Schreiben (Temp-Datei, `sync_all`, `rename`) für Einstellungen, Speicher der Analyse und Ortspakete |
| `texts.rs` | Vom Rust-Code erzeugte deutsche Meldungen (Texte der `.slint`-Dateien: `ui/texts.slint`) |
| `ui/` | `app.slint` (Einstieg), `backend.slint` (`global Backend`: alle Properties/Callbacks zwischen UI und Rust), `theme.slint`, `texts.slint`, `types.slint` (Structs), je eine Komponente pro Datei |
| `platform/mod.rs` | `trait Platform`, `enum PlatformEvent`, `post_event()` |
| `platform/desktop.rs` | `DesktopPlatform` |
| `platform/android.rs` | `android_main` (`#[unsafe(no_mangle)]`, ruft `run` mit `AndroidPlatform`), `AndroidPlatform` (JNI-Aufrufe in `MainActivity`), JNI-Natives per `native_method!` + `RegisterNatives`; einzige Datei mit `unsafe` |
| `platform/native_events.rs` | Reine Abbildung der Kotlin-Ergebnisse auf `PlatformEvent`s, auf dem Host getestet; dekodiert auch die Galerie-Pakete (Form, Grenzen und Wertebereiche geprüft, ungültige Zeilen werden übersprungen) und ruft die Erkennung auf |
| `platform/large_event.rs` | Prüft ein für die große Vorschau dekodiertes Foto (Größe passt zur Pufferlänge, Kante höchstens 2048 px), auf dem Host getestet |
| `platform/desktop_large.rs` | Desktop-Ersatz für das Laden der großen Vorschau (kurzlebiger Thread, neuer Auftrag ersetzt den alten) |
| `LargeImageLoader.kt` (Android) | Dekodiert die Fotos der großen Vorschau einzeln in einem eigenen Thread und gibt die Pixel an Rust; schreibt keine Dateien |
| `GalleryScanner.kt` (Android) | Liest die Galerie: zuerst alle MediaStore-Zeilen, dann EXIF und Vorschaubild; die Pixel für die Bilderkennung gibt es über die Schnittstelle `Recognizer` an Rust; siehe „Auto-Collage“ unter Abläufe |

### Plattform-Schnittstelle

```rust
pub trait Platform {
    fn pick_images(&self, max: usize);                  // → PlatformEvent::ImagesPicked
    fn save_to_gallery(&self, jpeg: Vec<u8>);          // → PlatformEvent::Saved
    fn share_supported(&self) -> bool;                 // vor dem Rendern geprüft
    fn restored_after_close(&self) -> bool;            // System hat den Prozess mit offener Collage beendet
    fn set_collage_open(&self, open: bool);            // für den Neustart-Merker
    fn share(&self, jpeg: Vec<u8>);                    // → PlatformEvent::Shared
    fn share_saved(&self);                             // teilt die zuletzt gespeicherte Galerie-Datei → Shared
    fn data_dir(&self) -> Option<PathBuf>;             // beschreibbares Verzeichnis für Einstellungen und Analyse
    fn forget_images(&self, paths: Vec<PathBuf>);      // vergisst nicht mehr genutzte Bildkopien (Android: Cache-Kopien löschen, Desktop: nichts)
    fn close_app(&self);                               // Zurück auf dem Startbildschirm beendet die App

    // Ortsnamen
    fn place_pack_fetch(&self) -> Option<Fetch>;       // HTTPS-Leser für den Paket-Thread; Desktop: Ordner; None = kein Download
    fn cancel_place_pack(&self);                       // trennt die laufende Verbindung; Standard: nichts

    // Auto-Collage
    fn gallery_access(&self) -> AccessFacts;           // Systemtatsachen, synchron
    fn request_gallery_access(&self);                  // Systemfenster → GalleryAccessChanged
    fn request_location_access(&self);                 // ACCESS_MEDIA_LOCATION → GalleryAccessChanged
    fn open_app_settings(&self);
    fn scan_gallery(&self, token: u64, with_location: bool, window: ScanWindow,
                    known: &[KnownPhoto]);             // → GalleryBatch …, GalleryProgress, GalleryScanDone
    fn analyse_older(&self, token: u64, with_location: bool, window: ScanWindow,
                     known: &[KnownPhoto]);            // alles ausserhalb des Fensters; Antworten wie scan_gallery
    fn gallery_version(&self) -> Option<String>;       // Namensraum der Foto-IDs; Wechsel verwirft Ergebnisse
    fn read_locations(&self, token: u64, window: Option<ScanWindow>, known: &[KnownPhoto]); // nur GPS; None = alle → GalleryBatch …, GalleryScanDone
    fn prepare_thumbnails(&self, ids: &[u64], with_location: bool); // einzelne Fotos vorziehen → GalleryBatch
    fn load_large_images(&self, token: u64, ids: &[u64], edge: u32); // ersetzt den Auftrag → LargeImage je Foto
    fn cancel_large_images(&self);
    fn open_photos(&self, ids: &[u64]);                // Vorschlag öffnen → ImagesPicked oder PickFailed
    fn cancel_gallery_scan(&self);                     // stoppt und löscht die Vorschaubilder im Cache
    fn local_utc_offset_min(&self) -> i16;
}

pub enum PlatformEvent {
    ImagesPicked { paths: Vec<PathBuf>, failed: usize }, // Kopien im App-Cache + Zahl der Fehlschläge; leer und 0 = abgebrochen
    PickCopying,                                       // Auswahl getroffen, die Plattform kopiert noch
    PickFailed(String),                                // Meldung für den Benutzer (z. B. Desktop ohne Argumente)
    Saved(Result<(), String>),
    Shared(Result<(), String>),
    BackPressed,
    GalleryAccessChanged(AccessFacts),
    GalleryBatch(GalleryBatch),                        // Grunddaten, Analyse, Orte oder Hintergrundanalyse
    GalleryProgress { token: u64, done: u32, total: u32 }, // Fortschritt der Analyse; bekannte Fotos zählen als erledigt
    LargeImage { token: u64, id: u64, image: Option<LargePixels> }, // RGBA eines Fotos; None = nicht lesbar
    GalleryScanDone { token: u64, complete: bool },    // genau eines je Lauf, auch bei Abbruch
}
```

`AccessFacts` sind reine Systemtatsachen (Bilder erlaubt, Teilzugriff, Begründung nötig, Ort erlaubt); ob das „erlaubt“, „teilweise“, „abgelehnt“ oder
„dauerhaft abgelehnt“ bedeutet, entscheidet Rust (`classify_access`). Kotlin speichert dazu nichts. `open_photos` beantwortet die Plattform mit demselben
`ImagesPicked` wie der Photo Picker; `prepare_thumbnails` meldet nie ein `GalleryScanDone`. Auf dem Desktop liest `--gallery <ordner>` JPEG/PNG aus
einem Ordner (Zeit = Dateidatum, kein GPS). Gesichter und Motive erkennt der Desktop mit demselben Code wie Android (Modelle aus
`crates/dimuli-app/models` bzw. `DIMULI_MODELS_DIR`), die Frontkamera liest er aus dem EXIF-Objektivnamen.

Safe-Area-Insets (Systemleisten, Display-Ausschnitt) liefert Slint selbst als `Window.safe-area-insets`; `ui/app.slint` rückt den Inhalt
damit ein (Desktop: 0), die Plattform meldet keine Insets.

Desktop (`DesktopPlatform`): `pick_images` liefert die beim Start übergebenen Pfade (`cargo run -p dimuli-app -- a.jpg b.jpg`,
alle Pfade; der Controller kürzt auf `MAX_IMAGES` (36) und zeigt den Hinweis; ohne Argumente `PickFailed`). `max` ist nur ein Hinweis.
`close_app` beendet auf dem Desktop die Slint-Event-Loop. `save_to_gallery` schreibt `dimuli-<Unix-Sekunden>.jpg` ins Arbeitsverzeichnis
(nie überschreibend: bei Kollision `-1`, `-2`, …; der volle Pfad wird geloggt). `share_supported` ist `false`: „Teilen“ meldet
sofort „nicht verfügbar“, ohne vorher zu rendern. `restored_after_close` ist immer `false`.

Android (`AndroidPlatform`): `pick_images` öffnet den System-Photo-Picker (`ACTION_PICK_IMAGES`, höchstens `max` Bilder);
Kotlin kopiert die Auswahl nach `cacheDir/picked/img-<n>` (`<n>` ist ein Zähler, der nie wiederverwendet wird; die Kopien bleiben über mehrere Auswahlen erhalten, bis zu 36, gemessen ca. 48 MiB bei 25 Fotos mit 12 MP). Photo-Picker-URIs, die schon gewählt sind, überspringt Kotlin. `forgetPicked(paths)` löscht Kopien nur nach Prüfung (kanonischer Elternordner `cacheDir/picked`, Namensmuster `img-<n>`), auf dem io-Executor und ohne Exception an den Aufrufer; `onCreate` räumt `picked/` beim Start vollständig auf.
JPEG und PNG werden unverändert kopiert; alles andere (HEIC/HEIF, WebP, AVIF, wo das Gerät es kann) wandelt Kotlin dabei mit
`ImageDecoder` um: sRGB, aufrecht ausgerichtet, ohne EXIF, als JPEG (Qualität 95) bzw. PNG bei Transparenz. Bilder über 64 MP
oder mit einer Kante über 16 384 px werden beim Kopieren verkleinert (reicht der Speicher nicht, bis zu drei weitere Versuche mit
halber Größe). Fehlschläge zählt Kotlin und meldet sie mit `nativeImagesPicked(paths, failed)`.
`configChanges` deckt alle Konfigurationsänderungen ab, die Activity wird also z. B. beim Drehen nicht neu erstellt.
Beendet Android den Prozess, während eine Collage existiert, auch auf dem Startbildschirm (`set_collage_open` aus `AppState::collage_open` → `onSaveInstanceState`), meldet
`restored_after_close` beim nächsten Start `true` und der Startbildschirm zeigt einen Hinweis; die Collage selbst wird in v1 nicht gespeichert.
`save_to_gallery` schreibt per MediaStore nach `Pictures/dimuli` (`IS_PENDING`, keine Berechtigung).
`share` schreibt `cacheDir/share/dimuli-<millis>.jpg` und öffnet über den eigenen `ShareProvider` den Chooser;
`saveToGallery` merkt nach erfolgreichem Veröffentlichen die MediaStore-URI (`lastSavedUri`, bei Fehler `null`); `shareSaved` prüft per Abfrage, dass die Zeile noch existiert, und öffnet den Chooser mit dieser URI (`ACTION_SEND`, `FLAG_GRANT_READ_URI_PERMISSION`, ohne Cache-Kopie); fehlt sie, meldet es `nativeShared(false)`. `Shared(Ok)` zeigt keine Meldung. `close_app` ruft `Activity.finish()` auf.

Die Kotlin-Logik (Umwandlung, Prüfungen im `ShareProvider`, Rücknahme beim MediaStore, Neustart-Merker) ist nur durch
Emulator- und Gerätetests abgedeckt, nicht durch `cargo test`.

Die Plattform liefert Ergebnisse mit `platform::post_event(event)` (beliebiger Thread); das nutzt
`invoke_from_event_loop` und findet den Controller über ein `thread_local`.

Alle Methoden kehren sofort zurück. Ergebnisse kommen asynchron als `PlatformEvent` über
`slint::invoke_from_event_loop` zum Controller.

### Gesten

Die Canvas-`TouchArea` meldet nur rohe Zeigerdaten in Canvas-Pixeln (`canvas-pressed/moved/released/long-pressed/scrolled/pinched`);
Rust entscheidet per `Gesture` (`Idle → Pressed → Panning | Swapping`, `Pinching`) und `cell_at`, was sie bedeuten.
Long-Press (500 ms) ist ein `Timer` in Slint; Bewegung über 10 px vor dem Ablauf macht aus dem Druck ein Verschieben.
Mausrad → `zoom` unter dem Zeiger, Pinch (`ScaleRotateGestureHandler`) → `zoom` um den Gestenmittelpunkt.
Trennlinien haben keine eigene `TouchArea`: Jede hat genau einen Griff mit quadratischer Zielfläche (Kantenlänge `Theme.touch-target`, 48 px,
zentriert auf dem Gap). Bei `press` prüft Rust zuerst die Griffe (bei Überlappung gewinnt der nächste Mittelpunkt) und startet
`Gesture::DraggingDivider`, sonst läuft die Zell-Logik. Die Griffe in `.slint` sind reine Darstellung.
Bei vielen Bildern überlappen die Griffe; in 16:9 können einzelne Felder ganz unter Griffen liegen (bei 25 Bildern etwa drei,
bewusst hingenommen, D-07): dort funktionieren Pinch-Zoom und das Ablegen beim Tauschen, aber nicht Verschieben oder das Starten eines Tauschs.

### Bildschirme

0. **Auto-Collage** (eigene Bildschirme und Teile):
   - **Start-Abschnitt „Vorschläge“:** bis zu 3 Karten (`suggestion-card.slint`, höchstens eine je Kriterium) und „Mehr Vorschläge“; Platzhalter während der
     Analyse, bei Teilzugriff „Auswahl ändern“, ohne Erlaubnis die Einwilligungskarte. Alle Karten sind gleich groß (`Theme.suggestion-card-width`).
     Während eines Scans bleiben gezeigte Karten stehen (siehe `fill_start`).
   - **Erklärbildschirm (`Screen::Explain`):** für Fotozugriff (normal, mit Begründung, dauerhaft abgelehnt) und für Ortsdaten; Zurück = „Nicht jetzt“.
   - **Katalog (`Screen::Catalog`)** mit allen Kriterien als Kachelraster (`criterion-tile.slint`: quadratische Vorschau, Name, Anzahl; 2 Spalten auf dem Telefon
     im Hochformat, `Theme.catalog-tile-width`), leere am Schluss, ausgegraut mit Grund und ggf. „Erlauben“ in der Kachel, und **Kriterien-Raster (`Screen::CatalogCriterion`)**, neueste zuerst.
   - **Große Vorschau (`Screen::Preview`, D-30):** Antippen einer Karte (Start oder Kriterien-Raster) zeigt den Vorschlag so groß wie möglich, mit Titel, Anzahl,
     „2 von 7“ und „Als Collage bearbeiten“; im Querformat stehen die Angaben daneben. Blättern per seitlichem Wischen (das Bild folgt dem Finger, die Nachbarn daneben,
     an den Enden gedämpft; ob weit (35 % der Breite) oder schnell genug, entscheidet Rust beim Loslassen, das Gleiten ist reine Darstellung), Pfeilknöpfen oder
     Pfeiltasten, ohne Umlauf. Die Liste wird beim Öffnen kopiert, ein laufender Scan ordnet sie nicht um; Vorschläge mit verschwundenen Fotos fallen heraus,
     betrifft es den gezeigten (oder sind Vorschläge aus bzw. der Zugriff weg), geht es zurück zur Liste. „Als Collage bearbeiten“ nutzt `OpenPhotos`; die Rückfrage
     zum Verwerfen kommt erst hier, und die aus demselben Vorschlag erstellte, unveränderte Auswahl wird ohne Rückfrage fortgesetzt. Zurück: Editor → Vorschau →
     Herkunft; das Raster merkt sich seine Scrollstelle (`remembered-scroll-view.slint`) und hält die zuletzt gezeigte Karte sichtbar.
     Zuerst steht die Mini-Vorschau da, dann eine scharfe Fassung (lange Kante 1280 px, Fotos höchstens 1024 px): Android `LargeImageLoader.kt` (`ImageDecoder`
     auf der MediaStore-URI, nie hochskaliert, Pixel per JNI, keine Dateien; `loadThumbnail` endet bei der Größe des MediaProvider-Vorschaubilds), erst der gezeigte
     Vorschlag, dann die Nachbarn (nicht während eines Scans; während eines Scans auch keiner mit mehr als 9 Fotos). Ein unlesbares Foto bricht den Auftrag ab.
     `onStop` bricht ab, die nächste Zugriffsmeldung fordert neu an. Bei Teilzugriff beginnt jede Rückkehr mit einem neuen Scan ab leerer Liste; die Vorschau
     wartet dessen Ende ab, bevor sie Einträge verwirft oder schließt.
     Zurück: Raster → Katalog → Start.
   - **Einstellungen:** „Vorschläge anzeigen“, „Ortsdaten nutzen“, „App-Berechtigungen öffnen“ und, nach abgelehnter Speicherung,
     „Speicherung erlauben“. Die Einwilligungen stehen in `settings.txt` (siehe „Einstellungen“); „Zurücksetzen“ behält sie.
   - **Zurück** (Geste und Knopf, `AppState::request_back`): zuerst offene Dialoge (während Export und Speichern wirkungslos),
     dann große Vorschau → Herkunft (Start oder Kriterien-Raster), Standard für Collagen, Info und Ortsdaten verwalten → Einstellungen → Start, Erklärbildschirm = „Nicht jetzt“,
     Raster → Katalog → Start, Editor → große Vorschau (falls von dort geöffnet) bzw. Start.
1. **Start:** Button „Bilder wählen“ und oben rechts ein Zahnrad (aus Formen gezeichnet, `gear-button.slint`; 48 px Touch-Ziel). Bei erhaltener Auswahl zeigt der Start stattdessen die Übersicht (`selection-grid.slint`, D-11): Vorschaubilder mit Entfernen-Knopf (48 px), „Bilder hinzufügen“ (Picker für die freien Plätze, danach Editor), „Collage bearbeiten“ und „Neue Collage“ (Rückfrage, verwirft alles). Die Rückfrage-Dialoge stapeln sich ohne Bindungsschleife; Zurück schließt zuerst den obersten.
2. **Einstellungen (`Screen::Settings`):** feste Leiste (`back-bar.slint`: „‹ Zurück“, Titel), darunter eine `ScrollView`
   mit vier Gruppen aus Überschrift und Karte (`settings-widgets.slint`: `SettingsGroup`, `NavigationRow`, `SwitchRow`,
   `SettingsHint`): „Collagen“ (Zeile „Standard für Collagen“ → Unterseite), „Vorschläge“ (Schalter, Löschhinweis, „Fotos neu
   analysieren“ mit Scan-Status, „Speicherung erlauben“), „Ortsdaten“ (Schalter, Löschhinweis, „Ortsdaten verwalten“, Fortschritt
   des Downloads) und „App“ („App-Berechtigungen öffnen“, „Info“ mit der App-Version als Unterzeile).
   Erreichbar nur vom Start ohne laufende Arbeit (`AppState::open_settings`); Zurück → Start (`Handled`).
   - **Standard für Collagen (`Screen::CollageDefaults`, `collage-defaults-screen.slint`):** Karten „Neue Collagen“ (Format,
     Abstand/Rand/Ecken, Hintergrund) und „Export“ (Größe, Qualität), darunter „Zurücksetzen“ (einmalige Rückfrage, reiner
     UI-Zustand; betrifft nur diese Werte, die Galerie-Einwilligungen und -Schalter bleiben). Geteilte Komponenten mit dem
     Editor-Panel: `SliderRow`, `ChoiceRow`, `SwatchRow`. Buttons speichern sofort; Schieberegler melden
     `settings-committed` erst beim Loslassen (`ValueSlider.released`), der Controller (`edit_settings`/`commit_settings`)
     speichert dann einmal. Ausstehende Änderungen (`AppState.settings_unsaved`) werden auch beim Verlassen der Unterseite
     gespeichert (`refresh`), falls ein Loslassen nie ankam.
     Erreichbar nur von den Einstellungen ohne laufende Arbeit (`AppState::open_collage_defaults`); Zurück → Einstellungen.
3. **Info (`Screen::About`):** Zurück-Leiste, App-Name und Version, Kurzbeschreibung, das `AboutSlint`-Widget
   (Pflicht der Slint-Lizenz: erreichbar über Start → Zahnrad → Einstellungen → Info), Überschrift „Open-Source-Lizenzen“ und die
   Lizenzkarten; alles unter der festen Zurück-Leiste scrollt als eine `ScrollView` (Tippen klappt den vollen Text auf; welcher Eintrag offen ist, ist reiner UI-Zustand in
   `about-screen.slint`). Erreichbar nur von den Einstellungen ohne laufende Arbeit (`AppState::open_about`);
   Zurück (Button und Geste) führt zu den Einstellungen und ist `Handled`, die App schließt sich dabei nicht.
4. **Editor:** Canvas, darunter Vorlagenleiste; darunter die Umschalter „Stil | Filter“ (`ChoiceRow`, 36 px gezeichnet, 48 px Touchfläche). „Stil“ klappt
   die Einstellungen (Format, Abstand, Radius, Farbe) aus, „Filter“ das Filter-Panel (`filter-panel.slint`, `preset-bar.slint`): Presets mit Vorschaubildern,
   Stärke (nur für Presets außer „Original“), 9 Regler (Doppeltipp setzt einen Regler zurück) und der Knopf „Vorher“ (`compare-button.slint`,
   gedrückt halten zeigt die ungefilterten Bilder). Hochformat: Stil- und Filter-Panel scrollen mit begrenzter Höhe (`CappedPanel`, `Theme.panel-max-height`);
   Querformat: im Seitenpanel. Aktionen „In Galerie speichern“ (JPEG-Export) und „Teilen“ in der oberen Leiste.

Lizenzdateien (`crates/dimuli-app/licenses/`, Format: je Lizenztext ein Abschnitt aus den Zeilen `@@@@ LICENSE <Name>`,
`@@@@ PACKAGES <a 1.0, b 2.0>`, `@@@@ TEXT` und dem vollen Text):
- `rust-crates.txt` wird mit `scripts/update-licenses.sh` aus `about.toml` und `about.hbs` per `cargo-about` erzeugt
  (nur Android-Ziele, ohne Build-/Dev-Abhängigkeiten) und eingecheckt; `--check` schlägt fehl, wenn die Datei veraltet ist.
  `cargo-about` ist nur ein Build-Werkzeug, keine Abhängigkeit der App.
- `other-components.txt` ist von Hand gepflegt: Slint (`LicenseRef-Slint-Royalty-free-2.0`, von `cargo-about` nicht
  lesbar), Skia samt der mitgelieferten Bibliotheken (FreeType, libjpeg-turbo, libpng, zlib, expat, Wuffs) und die
  Kotlin-Bibliotheken (`kotlin-stdlib`, `annotations`). Bei Updates von Slint, `skia-bindings` oder Gradle-Abhängigkeiten anpassen
  (das Skript warnt, wenn die Slint-Version nicht mehr passt).

Export ist kein eigener Bildschirm, sondern ein Ladezustand (`busy`) über dem Editor.
Zurück im Editor → Start bzw. große Vorschau, jeweils ohne Rückfrage (die Zurück-Geste verwirft nie); Collage, Bilder, Filter und Cache-Kopien bleiben erhalten. Der Start zeigt dann „Collage bearbeiten“ (`resume_editing`) und „Neue Collage“ (`request_new_collage` → Rückfrage → `confirm_new_collage` verwirft alles). Bei erhaltener Collage hängt die Bildauswahl neue Bilder an (`begin_picking`, `remaining_slots` freie Plätze; nur bei 36 Bildern gesperrt), und `remove_image` entfernt ein Bild nach Zellenreihenfolge; beides baut über `Collage::with_images` neu auf.
Das Lebenszyklus-Flag folgt der Collage: auch eine erhaltene Auswahl auf dem Start löst nach einem Prozessende den Neustart-Hinweis aus. Zurück auf dem Startbildschirm (auch während die Bildauswahl offen ist oder Bilder geladen werden) ist nicht behandelt (`BackOutcome::NotHandled`);
der Controller ruft dann `platform.close_app()` auf und die App schließt sich (D-14).

**Start der App (ANDR-09):** `android_main` schließt die App mit Log-Eintrag (`close_app`), wenn Slint nicht startet oder `register_natives` scheitert; es wird kein JNI-Aufruf mit schwebender Java-Exception abgesetzt.

### Modelle, Assets und Lizenzen

Die Modelle liegen im Repo unter `crates/dimuli-app/models/`; `manifest.tsv` nennt je Rolle Datei, Prüfsumme, Größe, Lizenz und
Quelle, `scripts/check-models.sh` prüft das. Der Gradle-Task `syncModels` kopiert das Manifest und genau die genannten Dateien
einmal (nicht je ABI) als Assets `models/` ins APK; `check-apk.sh` prüft, dass sie dort unverändert liegen.

| Datei | Zweck | Lizenz der Gewichte |
|---|---|---|
| `yunet.onnx` | Gesichter | MIT |
| `mobilenetv4-int8.onnx` | Vorfilter der Kaskade | Apache-2.0 |
| `tinyclip-vision-int8.onnx`, `scene-text.bin`, `scene-classes.tsv` | Naturwert, Motivwerte | MIT |

Die vollständigen Lizenztexte stehen in `models/LICENCES.txt` und auf der Info-Seite (`licenses/other-components.txt`).

### Release-Build

Die Signatur kommt aus `android/keystore.properties` (git-ignoriert, Vorlage `keystore.properties.example`) oder aus `DIMULI_STORE_FILE`, `DIMULI_STORE_PASSWORD`, `DIMULI_KEY_ALIAS`, `DIMULI_KEY_PASSWORD`; beide Quellen werden getrennt geprüft, die erste vollständige gilt. `requireReleaseSigning` bricht vor `buildRust` mit einer Meldung ohne Werte ab (Verweis auf `docs/STORE_PLAN.md` S2), wenn keine vollständig ist. Der Release-Build ist nicht debuggable, R8 läuft mit `optimization { enable = true }` und der Keep-Regel `android/app/src/main/keepRules/jni-bridge.keep`, die nur die `public`- und `native`-Methoden von `MainActivity` hält (die von Rust per Name gerufenen). `buildRust` hat Ein- und Ausgaben (Cargo-Dateien, `clippy.toml`, `crates/**`, ABIs, NDK; bei unveränderten Quellen UP-TO-DATE). `mapping.txt` wird pro Version archiviert (`docs/STORE_PLAN.md` S2).

Rust-Release-Profil (Workspace-`Cargo.toml`): `lto = "fat"`, `codegen-units = 1`, `opt-level = "s"` für die Laufzeit-Crates der
Erkennung (`tract-*`, `ndarray`, `rustfft`, `prost`). Das Release-APK darf höchstens 77 271 799 Byte gross sein (`check-apk.sh`,
Basis 37 271 799 Byte plus 40 MB); zuletzt gemessen 74 862 375 Byte am 24.12.2026 (Version 0.4.1). CI baut das signierte Release-APK bei Versions-Tags (Job `release-apk`) und prüft die Grenze dort mit
`check-apk.sh`.

## Abläufe

**Bilder wählen:** Start → `AppState::begin_picking` zeigt sofort den Ladezustand (eine zweite Auswahl ist gesperrt; Abbrechen
oder ein Fehler beenden ihn, D-08) → `platform.pick_images(remaining_slots)` → `ImagesPicked { paths, failed }` → Hintergrund-Thread liest
Bildgröße + erzeugt Vorschaubild → Controller erstellt `Collage` mit erster passender Vorlage → Editor.

**Auto-Collage:**

1. **Einwilligung:** „Erlauben“ → Erklärbildschirm → nur „Weiter“ ruft `request_gallery_access` → `GalleryAccessChanged`. Danach erscheint einmal der
   Erklärbildschirm für Ortsdaten. `ACCESS_MEDIA_LOCATION` zeigt auf API 33, 36 und 37 kein eigenes Systemfenster, der Erklärbildschirm ist also die
   einzige Frage. Kotlin liest GPS (`setRequireOriginal`) nur mit Zustimmung **und** Systemrecht; Rust verwirft GPS beim Übernehmen zusätzlich ohne Zustimmung.
2. **Scan:**
   - **Laden:** Vor dem ersten Scan nach dem Start lädt der Controller die gespeicherten Ergebnisse (siehe „Speicher der Analyse“) und
     übergibt `scan_gallery` die bekannten Fotos (ID und Änderungsstempel, höchstens 100 000). Jeder Lauf trägt ein Token; ein
     `GalleryScanDone` mit altem Token wird ignoriert.
   - **Stufe 1** liefert alle MediaStore-Zeilen in Paketen (200).
   - **Stufe 2** nimmt das Analysefenster, neueste zuerst, und **überspringt** bekannte, unveränderte Fotos
     (`GENERATION_MODIFIED`; Rust prüft zusätzlich die Größe). Für die übrigen lesen 4 Worker EXIF, erzeugen aus einem
     512-px-Vorschaubild das gespeicherte 256-px-Bild (`cacheDir/suggest`) und lassen Gesichter und Motive in **Rust**
     erkennen (`native_analyse`, synchron im Worker mit dem `Recognizer` aus `recognition/`; Antwort sind 11 Zahlen:
     Gesichtszahl, -fläche und neun Motivwerte, Fläche und Werte in Millionsteln, -1 = unbekannt, das Motiv nur vollständig).
     Jede Zeile eines Pakets hat 26 Zahlen (Tabelle in `GalleryScanner.kt`, die Motivwerte auf 17–25). Die Modelle lädt der Thread `models`
     einmal je Prozess aus den APK-Assets `models/`. Als analysiert gilt ein Foto nur mit Gesichtern **und** Motiv, sonst
     versucht es der nächste Scan erneut.
   - **Frontkamera:** `android.media.ExifInterface` kennt `LensModel` nicht. Stufe 2 liest deshalb den Dateianfang auf demselben
     Dateizugriff wie das EXIF und wertet ihn mit `native_front_camera` aus (1 ja, 0 nein, -1 unbekannt; Objektivnamen verlassen
     Kotlin/Rust nicht).
   - Die Summenzeile `scan: stage2` nennt u. a. `analysed`, `known`, `unknown`, `nature_known`, `large_runs` (Läufe des grossen
     Modells) und `front`.
   - **Fortschritt:** Während Stufe 2 meldet die Plattform `GalleryProgress` (Android etwa jede Sekunde; `total` ist das
     Analysefenster). Solange gescannt wird, zeigen Startbildschirm, Katalog und das Raster eines Kriteriums (`scan-status.slint`)
     eine Zeile „Fotos werden analysiert … n von m“ (ohne Zahlen, solange `total` fehlt) mit Fortschrittsbalken; ihre Höhe bleibt
     reserviert, damit nichts springt. Eine leere Kriterienliste zeigt solange „Wird analysiert …“. Kartentitel haben bis zu drei
     Zeilen; Selfie-Zeiträume nutzen kurze Monatsnamen, und im Raster eines Kriteriums entfällt dessen wiederholter Name
     (`criterion_card_title`).
   - **Ende:** Nach einem vollständigen Scan fallen Fotos, die nicht mehr gemeldet wurden, samt Ergebnissen und Orten heraus, auch
     bei Teilzugriff, und die Dateien werden neu geschrieben. Ein abgebrochener Scan entfernt nichts. Entzug der Erlaubnis oder
     „Vorschläge anzeigen“ aus leert Zustand und Cache.
   - **Orte aller Fotos:** Das Analysefenster begrenzt nur die teure Analyse. Mit erlaubten Orten liest nach dem Fenster
     ein zweiter Lauf (`ReadOlderLocations`, `read_locations` ohne Fenster) nur die EXIF-Orte aller übrigen Fotos,
     neueste zuerst, mit denselben 4 Workern und ohne Vorschaubild oder Dekodierung; Pakete bis 500 Fotos bzw. alle 2 s.
     Das gilt nach dem Scan wie nach nachträglich erlaubten Orten (dort erst `ReadLocations` für das Fenster).
     Fotos mit gespeicherter Antwort (`known_locations`, ID und Stempel, auch „kein GPS“) werden nicht geöffnet; diese
     Liste ist von den bekannten Analysen getrennt. Ein Lesefehler wird nicht gemerkt und beim nächsten Lauf wiederholt.
     „scan done“ kommt schon nach dem Fenster: Fortschrittszeile, ruhige Startkarten und das Entfernen verschwundener
     Fotos (`retain`) hängen am Fenster und sollen nicht auf tausende alte Fotos warten. Der zweite Lauf zeigt keinen
     Fortschritt, zeichnet nicht je Paket neu und markiert die Vorschläge erst am Ende einmal (nur wenn er
     Koordinaten brachte; Log `gallery: places done` und `scan: locations read=… known=… gps=… failed=… ms=…`). Endet ein
     Ortslauf unvollständig, folgt trotzdem die Hintergrundanalyse. Widerruf,
     entzogenes Recht, Vorschläge aus, neuer Scan und `onStop` brechen ihn ab; nach einem Abbruch setzt ihn die nächste
     Zugriffsmeldung fort. Der Desktop hat kein GPS und beendet diesen Lauf sofort; das Analysefenster (Dateidatum) und die
     Hintergrundanalyse hat er wie Android.
   - **Ganze Bibliothek (D-25):** Nach dem Fenster und dem Ortslauf (ohne Ortsrecht direkt nach dem Fenster)
     analysiert `AnalyseOlder` (`analyse_older`, Kotlin `analyseOlder`) alle übrigen Fotos, neueste zuerst, mit denselben
     Workern. Er schreibt **keine Vorschaubilder**; die Farbwerte misst Rust im Worker (`native_colors`, 256-px-Bild,
     dieselbe `color_stats`), die Zeile hat 40 statt 26 Zahlen (`KIND_BACKLOG`). Pakete bis 64 Fotos bzw. alle 5 s; kein
     Neuzeichnen je Paket. Vorschaubild-Anfragen, die grosse Vorschau und das Öffnen eines Vorschlags halten ihn an
     (keine neuen Fotos, bis sie fertig sind). Gespeichert wird höchstens alle 30 s (wie im Ortslauf), beim Abbruch und am
     Ende, nur die geänderte Datei.
     Die Vorschläge nehmen die Ergebnisse höchstens jede Minute und am Ende auf (`publish_backlog`); während des Laufs
     behalten die Startkarten ihren Platz (`hold_start`, erst nach der freien Wahl nach dem Fensterscan), am Ende wird einmal
     frei gewählt. Die offene grosse Vorschau hat ihre eigene Liste und ändert sich nicht.
     Fortschritt: „Ältere Fotos werden geprüft: n von m“ (m = Fotos ausserhalb des Fensters, bekannte zählen als erledigt).
     „Fotos neu analysieren“ bleibt dabei möglich. Logs: `scan: backlog start / done=n of m failed=f (je Minute) / end`
     und `gallery: older photos done`.
     Abbruch: Entzug des Zugriffs, Vorschläge aus, „neu analysieren“, neuer Scan und `onStop` wie beim Scan; ein
     nachträglich erlaubter Ort beendet ihn über `readLocations` (Orte zuerst, dann neu gestartet), ein entzogener über
     einen neuen Scan. Nach einem abgebrochenen Lauf setzt ihn die nächste Zugriffsmeldung fort; bekannte, unveränderte
     Fotos werden nicht gelesen. Laden 20 Bilder in Folge nicht, gibt der Lauf auf, speichert für diese nichts und startet
     in dieser Sitzung nicht mehr (erst wieder nach `cancelAndClear` oder einem Prozessneustart). Fehlt beim Farbwert der
     Speicher, bleibt die Farbe offen (`colors_deferred`) und ein späterer Lauf liest das Foto erneut.
   - **Unlesbare Fotos:** Meldet das Dekodieren des Vorschaubilds defekte Bilddaten
     (`ImageDecoder.DecodeException`, `SOURCE_MALFORMED_DATA`), wird das
     Foto als unlesbar gespeichert und gilt als bekannt, bis sich sein Änderungsstempel ändert, das Modell wechselt oder
     „Fotos neu analysieren“ läuft. Alle anderen Fehler (auch: nur die Erkennung liefert „unbekannt“) werden bei jedem Start erneut versucht.
   - **Stoppen:** `onStop` ruft `GalleryScanner.pause()`: Alle Arbeit wird abgebrochen, und bis `onStart` (`resume()`) antworten
     `scan` und `readLocations` sofort mit `done(token, false)`. So startet ein abgebrochener Scan nicht im Hintergrund neu; das
     nächste `onResume` setzt ihn fort, bereits gemeldete Fotos bleiben im Cache. Die Liste der bekannten Fotos übersteht die Pause,
     damit Vorschaubild-Anfragen sie nicht neu analysieren; nur ein neuer Scan und `cancelAndClear` leeren sie.
   - **Vorschaubilder:** Ein `PrepareThumbnails` nennt höchstens `MAX_THUMBNAIL_REQUEST` (64) Fotos, der Rest folgt, sobald
     Antworten eintreffen (auch leere). Ein neuer Scan und jede Zugriffsmeldung (Resume) vergessen offene Anfragen, weil die
     Plattform sie dabei abbrechen kann; während der Pause nimmt sie keine an.
3. **Vorschlagen:** Jedes Paket markiert die Daten; höchstens alle 300 ms läuft `suggest()` im Thread `suggest` auf einer Momentaufnahme. Der Thread `analyze`
   berechnet Farbwerte aus den Vorschaubildern (64 je Job).
4. **Vorschau:** Thread `preview` rendert je einen Vorschlag, sichtbare zuerst. Je Art läuft höchstens ein Job; Sequenznummern verwerfen veraltete Ergebnisse
   (z. B. nach „Ortsdaten“ aus).
5. **Öffnen:** `open_suggestion` → bei vorhandener Collage zuerst „Neue Collage“ → `open_photos(ids)` → `ImagesPicked` → weiter wie „Bilder wählen“.

Logs enthalten nur Anzahlen und Zeiten, nie Orte, IDs, Datei- oder Albumnamen.

**Bearbeiten (synchron, UI-Thread):** Geste in Slint → Callback → `collage.drag_divider/pan/zoom/swap` →
`view::update(...)` → Slint zeichnet neu. Keine Threads, keine Kopien der Bilder.

**Exportieren:** `AppState::begin_export` (nur im Editor und wenn nicht `busy`) setzt `busy = Exporting`, beendet laufende Gesten und liefert einen `ExportJob` (geklonte `Collage` + `ImageSource`s aus dem `ImageStore`) →
Thread `exporter`: `render()` (Panic wird per `catch_unwind` zum Fehler) → `post` → `AppState::finish_export` beendet `busy` (Ende des Ladezustands ist das Render-Ende, nicht die Antwort der Plattform) →
bei Erfolg `platform.save_to_gallery(bytes)` bzw. `share(bytes)` → `Saved/Shared` → Meldung (Teilen zeigt bei Erfolg keine Meldung, D-11); bei Fehler wird der `CoreError` geloggt und eine deutsche Meldung gezeigt
(Quellbild fehlt/unlesbar vs. allgemein). Während des Exports schluckt das Overlay alle Eingaben und die Zurück-Geste ist `Handled` (ohne Wirkung).

**Teilen:** „Teilen“ ruft `AppState::request_share` auf. Ist `share_supported` `false`, erscheint nur die Meldung „nicht verfügbar“ (kein Dialog, kein Export). Sonst öffnet `confirm_share` den wiederverwendbaren `ConfirmDialog`
(„Auch in der Galerie speichern?“ mit „Nur teilen“ / „Speichern und teilen“); Tippen daneben oder die Zurück-Geste schliesst ihn (`cancel_share`), es wird nichts exportiert. `answer_share(save_too)` startet genau einen Export
(`ExportAction::Share` bzw. `SaveAndShare`). „Nur teilen“ verläuft wie oben. Bei `SaveAndShare` hält `begin_saving_for_share` die JPEG-Bytes in `pending_share` und setzt `busy = Saving` (sichtbar, Zurück-Geste `Handled`), dann
`save_to_gallery(bytes)`; `save_finished` (Erfolg oder Fehler, mit der üblichen Meldung) gibt `busy` frei und liefert `AfterSave`: bei Erfolg `ShareSavedFile` (der Controller ruft `share_saved()`, geteilt wird die Galerie-Datei; die gehaltenen Bytes werden verworfen), bei Fehler `ShareBytes(bytes)` (Teilen über die Cache-Datei mit `share(bytes)`, danach sind sie freigegeben). Auch das einfache „Speichern“ setzt über `begin_saving` `busy = Saving` bis zum `Saved`-Event (ohne `pending_share`, es teilt nie). So wartet höchstens ein Plattform-Ergebnis;
das Zurückwerfen der Collage, ein fehlgeschlagener Export und `export_failed` verwerfen `pending_share`.

**Erneutes Teilen nach dem Speichern:** Nach jedem erfolgreichen Galerie-Speichern (einfaches „Speichern“ und „Speichern und teilen“) merkt `AppState` nur einen Fingerabdruck: den beim Exportstart geklonten `Collage`-Wert (Vorlage, Teiler, Zuschnitte/Zoom, Reihenfolge, Stil, Format, Filter; ids und Zahlen, keine Pixel) plus die `ExportOptions` (`saved_export`). Die JPEG-Bytes werden nicht gehalten; die Datei liegt in der Galerie, Kotlin merkt sich ihre URI. Ist beim Tippen auf „Teilen“ der aktuelle Stand gleich dem Fingerabdruck, liefert `request_share` `true`, es erscheint weder Dialog noch Export, und der Controller ruft `platform.share_saved()`: geteilt wird die Galerie-Datei selbst. Jede Änderung, ein fehlgeschlagenes Speichern, ein fehlgeschlagenes Teilen (`Shared(Err)`, z. B. weil der Benutzer die Datei gelöscht hat), `confirm_new_collage` und `export_failed` verwerfen den Fingerabdruck; dann gilt wieder der Dialog-Weg mit Cache-Datei. Nach einem Prozess-Neustart ist die Collage weg und damit auch der Fingerabdruck und die URI. Das einfache „Speichern“ speichert unverändert immer erneut. Speicherbedarf: ein geklonter `Collage`-Wert (wenige KB).

**Filtern:** Regler oder Preset (Slint) → `AppState` setzt die `Adjustments` der `Collage` und erhöht `filter_seq` (jede Änderung beendet auch ein gehaltenes „Vorher“) →
nach jedem `update` startet `begin_filter` höchstens einen Job (`filter_in_flight`): das Bild in Zellreihenfolge, das für die aktuelle Nummer noch nicht gefiltert ist, bei gleichem Stand das am längsten
nicht gefilterte (reihum, damit ein langes Ziehen alle Bilder auffrischt und nicht nur das erste) → Thread `filter`: `filter_preview` filtert eine Kopie der ungefilterten Quelle (`catch_unwind`) → `post` → `finish_filter` installiert das Ergebnis und
verwirft veraltete (Nummer nicht größer als `neutral_seq`), neutrale und unbekannte Ergebnisse; danach startet derselbe `update` das nächste Bild. Es gewinnt immer der neueste Reglerstand: ein Bild, das während des Ziehens fertig wird,
wird beim nächsten Stand neu gefiltert. Wird der Filter neutral (Original, alle Regler 0), löscht `clear_filtered` die gefilterten Vorschauen; neutrale Regler berühren keinen Pixel.
Gesten (`update_gesture`) starten nie einen Job, im UI-Thread läuft keine Pixelarbeit. Ein Fehler wird geloggt und für diese Nummer nicht wiederholt (das Bild bleibt ungefiltert).
Die Vorschaubilder der Presets rendert Thread `thumbnails` einmal pro Collage aus dem ersten Bild (`begin_thumbnails`/`finish_thumbnails`, `preset_thumbnails` mit denselben Presetwerten wie die Regler).
Der Export filtert jede Zelle nach dem Verkleinern mit `apply_adjustments` und `detail_px_for_crop`; bei Klarheit weicht er am Zellrand minimal von der Vorschau ab (Clamp-to-Edge statt der Nachbarpixel außerhalb des Zuschnitts), bewusst hingenommen.
Sind nach einer manuellen Regleränderung alle Regler wieder neutral, gilt „Original“ bei 100 % (FILT-07; nur bei echter Änderung, `after_manual_filter_change`). Der Filter wird nicht gespeichert: jede neue Collage beginnt bei „Original“ (Zurücksetzen in `finish_loading` und `confirm_new_collage`), Vorlagen- und Formatwechsel behalten ihn.

### Filter-Regler und Touch-Ziele

- **Doppeltipp auf einen Regler** (setzt ihn auf neutral): `ValueSlider` erkennt ihn selbst, weil `TouchArea.double-clicked` bei Touch auf Android nie auslöst (jedes Antippen endet mit einem Pointer-Exit, der den Klickzähler zurücksetzt). Im `pointer-event` zählen zwei
  Linksdrücke innerhalb von `Theme.double-tap-time` (500 ms, gemessen mit `animation-tick()`) und `Theme.double-tap-slop` (10 px) als Doppeltipp; der zweite löst `reset` statt eines Werts aus, `gesture-reset` unterdrückt den Rest der Geste (`moved`).
  Nur Regler mit `reset-on-double-tap: true` (die 9 Filterregler) tun das, die Regler im Stil-Panel und auf „Standard für Collagen“ bleiben unverändert und melden bei jedem Drücken einen Wert. Der Reset setzt die Wahl nur dann auf „Benutzerdefiniert“, wenn sich ein Wert wirklich ändert.
- **Touch-Muster 36/48:** Kompakte Knöpfe („Stil | Filter“ über `ChoiceRow.button-height`, „Vorher“ als `CompareButton`) sind nur `Theme.compact-button-height` = 36 px hoch gezeichnet, ihre Zelle und `TouchArea` aber `Theme.touch-target` = 48 px hoch; der gezeichnete Knopf sitzt mittig darin (Layout je Reihe 12 px höher).
  So bleibt die Richtlinie (Touch-Ziele ≥ 48 px) eingehalten.

### Formate

`AspectRatio::ALL` (Anzeigereihenfolge, in Zeilen zu je vier Buttons über `ChoiceRow`, im Editor-Panel und auf
„Standard für Collagen“): 1:1, 4:5, 3:4, 2:3 | 9:16, 4:3, 3:2, 16:9. Hochformate von quadratnah bis hoch, dann Querformate von
quadratnah bis breit; die zweite Zeile beginnt mit dem höchsten Format. Bei 3:2 und 16:9 mit maximalem Stil und
36 Bildern können Felder knapp unter `MIN_CELL_SIZE` starten (3:2: 0,049).

### Eigene Hintergrundfarbe

Nach den 6 Presets zeigt `SwatchRow` eine siebte Fläche (Farbkreis; mit aktiver eigener Farbe diese Farbe mit Ring,
`selected == colors.length`). Tippen → `Backend.color-picker-requested` → `AppState::open_color_picker` (nur Editor
mit Collage oder „Standard für Collagen“, nicht `busy`, nicht bei offener Rückfrage) setzt `color_picker: Option<ColorTarget>`
(`Collage` = geöffnete Collage, `Default` = Standardfarbe). `ColorPickerDialog` (`color-picker-dialog.slint`, nur
instanziiert, solange `color-picker-visible`) hält Farbton/Sättigung/Wert als reinen UI-Zustand (Slint
`Colors.hsv` / `to-hsv()`, keine HSV-Rust-Logik); „Übernehmen“ → `apply_picker_color(r, g, b)` (Editor: `update_style`,
Standard für Collagen: `set_background_color` + Speichern), „Abbrechen“ → `close_color_picker`. `request_back` schließt den
Dialog zuerst (`Handled`), ohne den Bildschirm zu verlassen. Im Settings-File steht eine Preset-Farbe immer als Index,
jede andere als `#RRGGBB`.

### Einstellungen (App-Standardwerte)

`AppState.settings: AppSettings` gilt für **neue** Collagen (`finish_loading` setzt Format und Stil) und für **jeden
Export** (`begin_export` kopiert Langkante und Qualität als `ExportJob.options`). Eine geöffnete Collage ändert sich
nie durch geänderte Einstellungen; Änderungen sind während `busy` gesperrt.

- **Speicherort** (`Platform::data_dir`, Datei `settings.txt`): Android `AndroidApp::internal_data_path()`
  (app-privat, keine Berechtigung, bei Deinstallation gelöscht); Desktop `$XDG_CONFIG_HOME/dimuli`, sonst
  `$HOME/.config/dimuli` (nur absolute Pfade). Laden einmalig beim Start (fehlend/unlesbar/zu groß → Werkseinstellung,
  nur Log). Die Datei-IO läuft bewusst im UI-Thread (winzige Datei, nur bei Tippen oder Loslassen). Speichern atomar (`settings.txt.tmp` → `rename`); schlägt es fehl, Log + Meldung
  `texts::SETTINGS_SAVE_FAILED`, die Werte gelten bis zum App-Ende weiter.
- **Format** (Text, eine Zeile je Schlüssel, `version=1` muss die erste Zeile sein, sonst Werkseinstellung):

  ```text
  version=1
  aspect=1:1            # 1:1 | 4:5 | 3:4 | 2:3 | 9:16 | 4:3 | 3:2 | 16:9 (alte Dateien laden weiter)
  spacing=0             # Collage-Einheiten, 0..=MAX_SPACING
  padding=0.01          # 0..=MAX_PADDING
  corner_radius=0       # 0..=MAX_CORNER_RADIUS
  background=0          # Index in BACKGROUND_PRESETS, oder #RRGGBB für eine eigene Farbe
  export_long_edge=3000 # 2000 | 3000 | 4000 | 6000
  jpeg_quality=95       # ganze Zahl 25..=100; 75/85/95 sind die Presets, alles andere gilt als „Eigene“
  suggestions=on        # on | off
  gallery_location=unasked # unasked | granted | declined
  gallery_asked=false   # ob der Fotozugriff schon angefragt wurde
  photos_consent_version=0   # beantwortete Fassung der Foto-Erklärung (aktuell 1)
  location_consent_version=0 # ebenso für die Ortsdaten
  gallery_storage=unasked    # unasked | allowed | declined
  ```

  Unbekannte Schlüssel werden ignoriert; ungültige oder außerhalb des Bereichs liegende Werte fallen je Schlüssel
  auf die Werkseinstellung zurück (kein Klemmen).
- **Schnittstelle für die Seite „Standard für Collagen“:** `AppState::set_default_aspect/_spacing/_padding/_corner_radius/
  _background`, `set_export_size`, `set_export_quality` (Index in den Presets) und für „Eigene“ Qualität
  `select_custom_quality` (Modus `custom_quality_mode`, ohne Wertänderung; ein Preset und der Reset beenden ihn),
  `set_export_quality_value` (Schieberegler, speichert beim Loslassen) und `step_export_quality` (−/+, speichert
  sofort). Die Setter liefern `true`, wenn gespeichert werden muss. Dazu `reset_settings_to_factory`. Der Controller
  (`change_settings`) speichert danach über die Plattform. Backend:
  - Callbacks `default-aspect-selected`, `default-spacing-changed`, `default-padding-changed`,
    `default-corner-radius-changed`, `default-background-selected`, `export-size-selected`,
    `export-quality-selected`, `export-quality-custom-selected`, `export-quality-changed`,
    `export-quality-stepped`, `settings-committed`, `settings-reset`.
  - Properties `default-*-index`, `default-spacing/-padding/-corner-radius`, `export-size-index`,
    `export-quality-index` (zeigt den Index von „Eigene“, solange der Modus aktiv oder der Wert kein Preset ist),
    `export-quality` sowie die Konstanten `custom-quality-index` und `custom-background-index` aus Rust.

## Speicher der Analyse

Zwei Dateien im App-Verzeichnis (`Platform::data_dir`), feste Satzlängen, alle Zahlen little-endian:

| | `analysis.bin` | `locations.bin` |
|---|---|---|
| Kopf | 28 Byte: Kennung `DMLA`, Formatversion, `model_key`, Hash der Galerie-Version, Anzahl | 20 Byte: Kennung `DMLL`, Formatversion, Hash der Galerie-Version, Anzahl |
| Satz | 125 Byte: Foto-ID, Änderungsstempel, Größe; Merker; Gesichtszahl; EXIF-Zeitzonen-Abstand; grösste Gesichtsfläche; neun Motivwerte (Natur zuerst); mittlere Sättigung, gesättigter Anteil, 12 Farbton-Anteile | 45 Byte: Foto-ID, Änderungsstempel, Größe; Merker; Breite, Länge; Höhe |
| Prüfsumme | 8 Byte FNV-1a am Ende | ebenso |
| Höchstzahl | 100 000 Sätze (die mit den neuesten Stempeln), 12 500 036 Byte | 100 000 Sätze (wie `MAX_GALLERY_PHOTOS`), 4 500 028 Byte |

- Die Formatversionen sind getrennt: `analysis.bin` hat Version 2 (neun Motivwerte), `locations.bin` Version 1. Eine
  Analyse im alten Format wird verworfen und neu berechnet, gespeicherte Orte bleiben lesbar. Der Merker „unlesbar“
  kam ohne neue Formatversion dazu: Dateien ohne ihn bleiben lesbar (eine ältere App verwirft eine Datei, die ihn setzt).
  Orte hängen nicht an einer vollständigen Analyse: `locations.bin` behält auch die Orte noch nicht neu analysierter Fotos.
  Nur ein Ort, dessen Analyseeintrag einen anderen Stempel oder eine andere Grösse hat, wird nicht gespeichert.
- Die Merker sagen, was vorhanden ist: Gesichter, Motiv, Farben (oder fehlgeschlagen), Kamera bekannt / Frontkamera,
  EXIF-Zeitzone, fertig analysiert, unlesbar bzw. GPS und Höhe.
- Beim Lesen werden Kennung, Versionen, exakte Länge, Merker, eindeutige Foto-IDs, Wertebereiche und Prüfsumme geprüft; eine
  beschädigte oder unpassende Datei wird verworfen und gelöscht.
- Geschrieben wird atomar (`atomic_file.rs`). Jede Datei hat eine eigene Generation: Ein Löschen entwertet ältere Schreib- und
  Ladeaufträge, sodass nichts Gelöschtes zurückkommt.
- **Löschregeln:** „Vorschläge anzeigen“ aus oder Fotozugriff entzogen → beide Dateien; „Ortsdaten nutzen“ aus, abgelehnt oder
  Ortsrecht entzogen → `locations.bin`; Deinstallation entfernt alles.
  „Fotos neu analysieren“ (Einstellungen; nur mit Vorschlägen, beantworteter Erklärung und lesbarem Zugriff, gesperrt
  während eines Scans) löscht beide Dateien und alle Ergebnisse im Speicher (`reanalyse_photos`: `CancelScan`,
  `DeleteStored`, neuer `Scan` ohne bekannte Fotos); Zustimmungen und Einstellungen bleiben.
- **Teilzugriff** (Android 14+, „Nur ausgewählte Fotos“): Die Dateien bleiben, ein Wechsel dorthin löscht sie nicht. Nach dem
  nächsten vollständigen Scan enthalten sie nur noch die ausgewählten Fotos; Ergebnisse und Orte abgewählter Fotos werden
  entfernt.

**Rechte (D-16, D-18, D-26):** `AppState::stored_rights() -> StoredRights { analysis, locations }` ist die
einzige Regel, was auf dem Gerät liegen darf: `analysis` nur bei eingeschalteten Vorschlägen, lesbarem Zugriff und
`storage_allowed()`; `locations` nur zusätzlich mit erlaubten Orten (Zustimmung und Systemrecht) und
`location_storage_allowed()`. Was nicht erlaubt ist, liefern die Übergänge als `GalleryCommand::DeleteStored`: Vorschläge aus,
Ortsdaten aus oder abgelehnt (auch über Zurück, `take_back_commands`), entzogener Foto- oder Ortszugriff und jeder Start
(`start_gallery`; das wiederholt auch ein fehlgeschlagenes Löschen). Der Controller speichert zuerst die Einstellungen und
führt das Kommando dann mit `run_store_command` aus; scheitert das Löschen (`StoreEvent::DeleteFailed`), erscheint
`texts::STORE_DELETE_FAILED`. In einem Kommandopaket laufen Löschungen zuerst.

*Laden:* einmal, beim ersten `Scan`-Kommando nach dem Start und nur mit `stored_rights().analysis`. Der Controller
(`StoredLoad`) hält den Scan zurück, bis `StoreEvent::Loaded` da ist, übernimmt die Ergebnisse mit
`AppState::install_stored` und übergibt danach `known_photos` an die Plattform; bekannte, unveränderte Fotos werden nicht neu
analysiert und zählen in der Fortschrittszeile als erledigt. Was während des Ladens gelöscht wurde, wird verworfen; ein Fehler
führt zum Scan ohne Speicher. Die Dateien sind ungültig, wenn sich die Galerie-Version oder `analysis_store::model_key()`
(FNV-1a über `models/manifest.tsv` mit den SHA-256 der Modelle und `RECOGNITION_VERSION`) ändert; Ortsdaten hängen nur an der
Galerie-Version. Mit `DIMULI_MODELS_DIR` (nur Desktop) zählt weiterhin das Manifest, mit dem die App gebaut wurde.

Beim Laden werden liegengebliebene `*.tmp`-Dateien entfernt.

*Schreiben:* `GalleryCommand::SaveStored`, nur die geänderte Datei (`AnalysisCache::analysis_changed` /
`locations_changed`): während des Scans höchstens alle 5 s, in den Hintergrundläufen höchstens alle 30 s,
nach der Farbanalyse, nach einem vollständigen Scan (sobald er Ergebnisse entfernt hat) und nach einer neuen Zustimmung. `run_store_command` prüft die Rechte im
Moment des Schreibens. Analysen werden nur für Fotos mit Gesichtern und Motiv (oder als unlesbar) gespeichert; Orte nur in `locations.bin`.

*Zustimmung (D-22, D-25, D-28):* `ExplainPurpose::Storage` zeigt installierten Versionen die neuen Texte einmal, ohne
Systemdialog (Fotos, danach bei erlaubtem Ort die Ortsdaten); bis zur Antwort kommt die Erklärung bei jedem Start wieder.
„Nicht jetzt“ zu den Fotos lehnt nur das Speichern ab (`Speicherung erlauben` in den Einstellungen), „Nein danke“ zu den
Ortsdaten wirkt wie der Schalter. Die `*_consent_version` wird nur gesetzt, wenn der gezeigte Text das Speichern nannte.

Android schliesst alle App-Daten von Cloud-Backup und Geräteübertragung aus (`res/xml/data_extraction_rules.xml`,
`allowBackup="false"`).

## Ortsnamen und optionale Ortsdaten

Die normale Vorschlagsberechnung kann bei K3, K5 und K6 den Titel aus der Standortgruppe ergänzen. `place_data.rs` prüft das versionierte Verzeichnis, sucht nahe Siedlungen und wählt einen Namen nur bei eindeutigem Weiler beziehungsweise klarer Mehrheit in der Gruppe. Die Weiler-Regel gilt je Punkt über alle Verzeichnisse zusammen (gleichnamige Treffer, etwa ein Grenzort in zwei Paketen, sind keine Konkurrenten). `suggest_with_place_names` übergibt alle Standortgruppen eines Laufs in einem Aufruf; `Lookup::names_of` löst jede Koordinate einmal auf, Paket für Paket: jedes passende Paket wird pro Lauf einmal gelesen und immer nur eines dekodiert im Speicher gehalten. Standortentzug entfernt alte Standortvorschläge sofort über die bestehende Berechtigungslogik. Ändert sich die Menge der installierten Pakete, wird neu berechnet; Karten und offene Vorschau bleiben, bis das neue Ergebnis die Namen ersetzt, und ein Ergebnis mit den alten Paketen wird verworfen.

Die App enthält selbst keine Ortsdaten; die Schweiz ist ein Länderpaket wie jedes andere. `place_packages.rs` verwaltet die Länderdateien im privaten App-Speicher. Kontinente und Welt sind Auswahlen über dieselben Länder. Die Pakete liegen unter der festen Adresse `https://dimuli.dstaeheli.ch/places` (`ROOT`); `DIMULI_PLACE_PACK_URL` überschreibt sie beim Bauen nur für Testbuilds, die Desktop-Vorschau liest mit `DIMULI_PLACE_PACK_DIR` aus einem Ordner (`DIMULI_PLACE_PACK_DELAY_MS` bremst sie je Block). Der Ablauf für Export und Bereitstellung steht in `tools/place-data/README.md`. `tools/place-data/countries.tsv` legt die Länderliste fest (217 Länder, Weltauswahl 69 MB), `verify.py` prüft ein Paketverzeichnis.

**Ablauf.** Verwaltet wird alles auf dem Bildschirm „Ortsdaten verwalten“, der aus den Einstellungen geöffnet wird. Er liest zuerst den gespeicherten Stand und holt danach selbst die Paketliste; das Öffnen der Einstellungen allein baut keine Verbindung auf. Pakete werden nur auf Wunsch geladen oder gelöscht, immer eine Aktion zugleich, in einem eigenen Thread.

**Liste** (`place_packages/rows.rs`). `rows(&Inventory)` liefert flache Zeilen: Welt und Kontinente (mit Zustand „Nicht geladen“, „Teilweise installiert“ oder „Installiert“), alle zugeklappt, danach nur die Länder auf dem Gerät ohne Kontinent (beschädigt und nicht mehr im Katalog); `Inventory::unfold` fügt die Länder der offenen Kontinente ein. Eine Zeile hat ein `Area` (Welt, Kontinent, Land; Überschriften keines), dessen Schlüssel zur UI und zurück geht, Fehlendes und Updates getrennt und je eine Angabe, ob sie laden, aktualisieren oder löschen kann. „Laden“ holt bei Gruppen nur Fehlendes; Updates laufen über die Länderzeile oder „Alle aktualisieren“. Eine Zeile mit genau einer Aktion hat den Knopf neben dem Text, sonst stehen die Knöpfe darunter.

**Rückfragen** (`state/place_packs.rs`). Vor dem Löschen von Kontinent oder Welt und vor einem Download ab 10 000 000 Byte, auch bei „Alle aktualisieren“ und „Erneut versuchen“. Die Antwort wird gegen den dann aktuellen Stand ausgewertet und gilt nur einmal; Zurück schliesst zuerst die Frage.

**Auftrag, Fortschritt, Bericht.** Jede Aktion bekommt ihr eigenes `Control`. Ein Download ist zusätzlich ein `Job`: Bezeichnung (Gebiet, Land oder „Updates“), Ländercodes, Gesamtbytes aus dem Katalog (nie aus `Content-Length`) und das `Control`. Solange er läuft, liest ein `Timer` im Controller alle 200 ms `Control::snapshot`. Länderzahl, Megabytes (abgerundet) und Balken wachsen nur; ein übersprungenes Paket füllt den Balken und zählt nicht als geladenes Land. Was davon schon in der Megabyte-Angabe stand, bleibt stehen, weil die Anzeige nie rückwärts läuft. Fertige Länder erscheinen sofort als installiert. `AppState.busy` bleibt frei, der Download läuft also auf anderen Bildschirmen weiter; die Einstellungen zeigen dieselbe Zeile. Am Ende entsteht aus dem `Report` ein Text: Auf „Ortsdaten verwalten“ bleibt er bis zur nächsten Aktion oder bis der Bildschirm neu geöffnet wird und bietet „Erneut versuchen“ für die noch fehlenden oder veralteten Länder des Auftrags an; anderswo meldet ihn das Hinweisband. `Controller::cancel_place_packs` (Knopf „Abbrechen“ und `run` nach `window.run()`) setzt den Merker und ruft `Platform::cancel_place_pack` auf. So endet der ganze Auftrag und gibt die Schreibsperre frei, statt nach der getrennten Verbindung die nächsten Länder zu versuchen. Ein Ergebnis gilt nur für den Zustand, der die Aktion gestartet hat (`Arc::ptr_eq` auf ihr `Control`): Meldet ein Worker einer früheren Activity Änderungen, werden nur die Vorschläge neu berechnet, und ein offener, untätiger Bildschirm liest den Stand neu.

**Auftragsschleife** (`run_controlled`; die Regeln laufen auf dem Host). Ein Download lädt die fehlenden und veralteten Länder nacheinander. Je Paket: Abbruch prüfen, Frist starten, abrufen, SHA-256, Grösse und Format prüfen, Daten atomar schreiben, zuletzt die Zeigerdatei `XX.current`. Erst sie macht eine Version aktiv. Der `Report` nennt verlangte und geladene Anzahl, wie viele davon eine installierte Version ersetzt haben, fehlgeschlagene Länder und den Grund eines vorzeitigen Endes (`Stop`).

| Fehler eines Pakets | Folge |
|---|---|
| falsche Prüfsumme, Grösse oder Format; 3xx, 4xx, zu grosse Antwort | Paket überspringen |
| Übertragungsfehler, Zeitlimit, 5xx | überspringen; zwei in Folge beenden den Download |
| 429 | Download beenden |
| lokaler Schreibfehler | Download beenden |

**Abbruch und Zeitlimit** (`place_packages/transfer.rs`). `Control` wird von Auftrag und Leser geteilt: Abbruch-Merker, empfangene Bytes, Frist, fertige Länder und übersprungene Bytes. Jedes Paket und die Paketliste haben 60 s plus Grösse durch 20 kB/s (`time_limit`). Fertige Länder bleiben nach einem Abbruch installiert, nur das laufende Paket wird verworfen. Die App läuft dafür weder als Dienst noch mit Benachrichtigung.

**Android.** `readPlacePack(address, limit)` folgt keinen Weiterleitungen und liefert immer einen Rahmen aus Statusbyte, SHA-256 und Daten, den `parse_frame` liest. Nach der Antwort und nach jedem Block fragt Kotlin über `nativePlaceProgress`, ob es weitergehen soll. Rust fragt nach jedem Abruf zuerst `Control` nach Abbruch und Frist, erst dann zählt der Status; eine absichtlich getrennte Verbindung gilt so nicht als Übertragungsfehler. Eine blockierte Leseoperation beendet `cancelPlacePack` (`Platform::cancel_place_pack`, auch aus `onDestroy`), das die Verbindung auf einem eigenen Thread trennt. Ohne Trennen endet sie nach der Lesezeit von 20 s. Ein gewollter Abbruch erzeugt keine Fehlerzeile im Log.

**Restrisiko (Kopfzeilen).** Die Frist wird erst geprüft, wenn die Antwort da ist. Ein Server, der die Kopfzeilen byteweise schickt, hält die Lesezeit von 20 s immer wieder ein; diesen Abruf beendet dann nur „Abbrechen“ oder das Ende der App.

**Restrisiko (N-04).** Die Paketliste ist nicht signiert; wer den Server kontrolliert, kann Liste und Pakete zusammen ersetzen. Akzeptiert: HTTPS ohne Weiterleitung, eigene Domain und die Prüfung der Dateien im Veröffentlichungs-Workflow. Eine Signatur bräuchte eine neue Abhängigkeit.

**Gespeicherte Daten** (`Platform::data_dir`, Unterordner `place-packs`): `catalog.tsv` (letzte Paketliste), je Land `XX.current` (eine Zeile wie im Katalog, höchstens 1 kB) und die Daten `XX-<SHA-256>.dat`. Ein defekter Eintrag (unlesbare Zeigerdatei, fehlende Daten oder falsche Grösse) wird geloggt und übergangen; er lässt sich neu laden oder löschen. Jede Paketaktion entfernt unter der Schreibsperre (zuerst also beim Öffnen von „Ortsdaten verwalten“, nicht schon bei den Einstellungen) Daten- und Temp-Dateien, auf die keine Zeigerdatei verweist. Die Daten sind öffentlich und hängen an keiner Einwilligung.

## Grenzen und Konstanten (v1)

| Konstante | Wert | Grund |
|---|---|---|
| `MAX_IMAGES` | 36 | 6x6-Raster; darüber verdecken die 48-px-Griffe der Trennlinien auf dem Handy zu viel der Felder für Verschieben und Tauschen (D-06); der Photo Picker wird mit 36 geöffnet, der Desktop kürzt längere Argumentlisten mit Hinweis |
| `PREVIEW_MAX_EDGE` | 2048 px | Speicher in der UI begrenzen; bis 9 Bilder 2048 px, darüber `preview_max_edge(n)` = abgerundet 2048 · √(9/n) (36 Bilder: 1024 px), damit der Vorschauspeicher auf dem Stand von 9 Bildern bleibt |
| `FULL_STYLE_CELLS_PER_LINE` | 4 | Bis 4 Felder pro Zeile/Spalte gilt der Stil unverändert (1–9 Bilder pixelgleich); ab 5 wirken Abstand, Rand und Eckenradius mit dem Faktor 4/n (`Collage::effective_style`, Vorschau und Export gleich, D-01/D-02) |
| `DETAIL_SIGMA_REL` | 0.005 | Sigma der Klarheits-Unschärfe als Anteil der kurzen Kante des ganzen Bildes (D-09, bildrelativ, in Vorschau und Export gleich); kleiner als `SIGMA_MIN_PX` = 0,8 px lässt Klarheit aus; vom Besitzer in 09-08 so bestätigt |
| `SLIDER_MAX` | 100 | Reglerbereich −100…100, Verblassen 0…100; Stärke eines Presets 0–100 % (`FULL_INTENSITY`) |
| `PRESET_THUMB_PX` | 168 px | Längste Kante der Preset-Vorschaubilder (`Theme.preset-thumb` 64 logische px bei etwa 2,6 Geräte-Pixeln je logischem Pixel) |
| `EXPORT_LONG_EDGE` | 3000 px | Gute Qualität bei vertretbarer Dateigröße |
| `DECODE_MAX_PIXELS` | 64 MP | Schutz vor manipulierten/riesigen Bildern; 64 MP RGBA sind 256 MB, der Export braucht nur 3000 px, Android verkleinert größere Bilder schon beim Kopieren |
| `DECODE_MAX_EDGE` | 16 384 px | Längste erlaubte Kante |
| `DECODE_MAX_ALLOC` | 256 MiB | Obergrenze für den Dekodier-Puffer; begrenzt auch 16-Bit-Quellen |
| `MESSAGE_HIDE_AFTER` | 3 s | Erfolgsmeldungen verschwinden von selbst; Fehler und Hinweise bleiben |
| `MIN_CELL_SIZE` | 0.05 | Feld wird beim Ziehen nicht schmaler als 5 % der Collage-Breite; in 16:9 mit vielen Bildern und maximalem Stil können Felder schon darunter starten, ihre Trennlinien bleiben dann stehen |
| `MAX_SPACING` / `MAX_PADDING` / `MAX_CORNER_RADIUS` | 0.05 / 0.1 / 0.1 | Grenzen des gespeicherten Stils (Schieberegler); wirksam wird der Stil über `effective_style` |
| `MAX_ZOOM` | 5.0 | Sinnvolle Obergrenze für Pinch-Zoom |
| `ANALYSIS_DAYS` / `ANALYSIS_MAX_PHOTOS` | 730 Tage / 3000 | Fenster, das zuerst analysiert wird (D-25); alle übrigen Fotos folgen im Hintergrund |
| `MAX_GALLERY_PHOTOS` | 100 000 | Obergrenze der Fotos im Zustand |
| `SUGGEST_DEBOUNCE_MS` | 300 ms | Vorschläge höchstens so oft neu berechnen |
| `PREVIEW_LONG_EDGE` / `MAX_PREVIEWS` | 360 px / 60 | Mini-Vorschauen im Speicher; sichtbare werden nie verdrängt |
| `ANALYZE_BATCH` | 64 | Vorschaubilder je Farb-Job |
| `FACE_INPUT` / `FACE_SCORE` | 320 px / 0,60 | Eingabe und Mindestwert der Gesichtserkennung (YuNet) |
| `SCENE_PREFILTER` | 0,200 | Ab diesem Wert des kleinen Modells läuft das grosse |
| `MAX_ANALYSIS_EDGE` | 512 px | Längste Kante eines Vorschaubilds für die Erkennung |
| `MAX_THUMBNAIL_REQUEST` | 64 | Fotos je Vorschaubild-Anfrage |
| `SAVE_INTERVAL` / `BACKGROUND_SAVE_INTERVAL` | 5 s / 30 s | Höchstens so oft wird während des Scans bzw. der Hintergrundläufe gespeichert |
| `BACKLOG_PUBLISH_INTERVAL` | 60 s | So oft nehmen die Vorschläge die Ergebnisse der Hintergrundanalyse auf |
| `MAX_ANALYSIS_RECORDS` | 100 000 | Sätze in `analysis.bin`, wie `MAX_GALLERY_PHOTOS` |
| `MAX_LOCATION_RECORDS` | 100 000 | Sätze in `locations.bin`: ein Ort je Foto im Zustand, damit keiner bei jedem Start neu gelesen wird |
| `LARGE_LONG_EDGE` / `MAX_SOURCE_EDGE` | 1280 px / 1024 px | Große Vorschau und ihre Fotos |
| `MAX_BATCH_ROWS` | 1000 | Größte Zeilenzahl eines JNI-Pakets |
| Export-Format | JPEG, Qualität 95 (einstellbar: Niedrig 75, Normal 85, Hoch 95 oder eigener Wert 25–100), Langkante 3000 px (einstellbar 2000–6000) | Galerie- und Teilen-kompatibel |

Überschreitet ein Bild eine der `DECODE_*`-Grenzen, sieht der Benutzer die Meldung „zu groß“ (nicht „unlesbar“).

Gemessen (Phase 10.2):

| Messung | Wert |
|---|---|
| OnePlus 9 Pro, echte Galerie, 962 Fotos, erster Scan | 21,2 s (das damalige Limit von 180 s gilt seit Phase 10.3 nicht mehr), Spitzenspeicher 365 MB (Grenze 400 MB) |
| OnePlus 9 Pro, erste Vorschläge | 0,8 s |
| OnePlus 9 Pro, künstliche Bilder, hochgerechnet auf 3000 Fotos | 97–121 s |
| Emulator, 3000 Fotos, Neustart mit gespeicherten Ergebnissen | 0 neu analysiert, Scan 1,3 s, erste Vorschläge etwa 1,7 s; `analysis.bin` 279 kB, `locations.bin` 135 kB |
| Laden von 10 000 gespeicherten Sätzen | 15–30 ms |

Gemessen (Phase 10.3, 24.12.2026, Debug-Builds):

| Messung | Wert |
|---|---|
| OnePlus 9 Pro, 9349 Fotos, erster Scan (952 Fotos) / erste Vorschläge | 50,8 s / 0,5 s |
| OnePlus 9 Pro, Orte der übrigen Fotos / Analyse der 8397 älteren Fotos | 15,3 s / 569 s, einmalig |
| OnePlus 9 Pro, Spitzenspeicher | 361–369 MB, einmal 462 MB (Grenze 400 MB, Ursache offen) |
| Emulator API 36, 3000 Testfotos | 275,8 s, Spitze 315 MB, kein ANR; nach Neustart 0 neu analysiert, erste Vorschläge 2,5 s (Ziel 2 s) |

Nicht gemessen: Trefferquote und Präzision der Erkennung (D-20) und der Spitzenspeicher, wenn die große Vorschau während des
ersten Scans offen ist.

Speicher mit Filter: Mit aktivem Filter hält jedes Bild die ungefilterte Quelle und die gefilterte Vorschau, also etwa das Doppelte des Vorschaubudgets; ohne aktiven Filter gibt es keine gefilterten Vorschauen.
Im Emulator (09-09, echte 12-MP-Fotos) lag `VmHWM` mit 9 Fotos und „Dramatisch“ bei 615 MB, mit 36 Fotos und „Lebendig“ samt Ziehen bei 587 MB (Phase 8 ohne Filter: 486 MB bei 25 Fotos), also etwa +100 bis +115 MB.
Beim Hinzufügen schrumpft das Vorschaubudget mit: `LoadRequest.reload` dekodiert zu große behaltene Vorschauen neu auf `preview_max_edge(neu)` (`replace_preview`; schlägt das fehl, bleibt die alte). Im Emulator (10-10, 9 + 27 Fotos mit „Warm“) lag `VmHWM` bei 649 296 kB.
Der Filter konvergierte in 2,4 s (9 Fotos) bzw. 3,4 s (36 Fotos); der Export von 36 Fotos dauerte etwa 40 s.

Auto-Collage im Emulator (API 36, 3000 Fotos, 10.1-22/23): erste Vorschläge nach 1,2–1,4 s (Ziel < 2 s), `VmHWM` etwa 270 MB (Ziel < 400 MB), kein ANR.
Der volle Scan dauert 29–35 s und verfehlt das Ziel von 30 s knapp; der Besitzer hat das am 18.12.2026 akzeptiert (Gesichtserkennung auf 512 px statt 256 px).
Auf dem OnePlus mit 9347 Fotos (959 analysiert) sind es 9,7 s. Messung: `android/scripts/measure-gallery.sh`.

## Bewusst nicht in v1

Bildschirmleser (TalkBack) sind bis zu Slints Android-Barrierefreiheit zurückgestellt (D-01). Persistenz/Projekte speichern, Undo/Redo, Text/Sticker, freie Anordnung,
Übersetzungen (nur vorbereitet). Ebenfalls nicht gebaut (Filter sind es): Vignette, Filter pro Bild und ein Standardfilter in den Einstellungen. Die Architektur verbaut nichts davon: Undo z. B. wäre ein Stapel von
`Collage`-Klonen im Controller.
