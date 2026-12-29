# Plan: dimuli – Collage-Maker (Rust + Slint, Android)

## Kontext

dimuli ist eine Android-App, die 1 bis n Bilder in Felder einer Collage anordnet und das Ergebnis in die
Galerie speichert oder teilt. Das Repo enthält bisher nur `CLAUDE.md`. Für die erste Version gilt:
- Vorlagen je Bildanzahl, deren Trennlinien sich verschieben lassen
- Bild im Feld verschieben und zoomen, Bilder zwischen Feldern tauschen
- Abstand, Rand/Eckenradius, Hintergrundfarbe und Seitenverhältnis (1:1, 4:5, 9:16, 16:9)
- Export in die Galerie und über den Teilen-Dialog (Teilen fragt, ob die Collage zusätzlich in der Galerie gespeichert werden soll)
- Entwicklung und Test komplett in WSL2: Der Android-Emulator läuft dort über KVM, sein Fenster erscheint über WSLg

Ist-Zustand der Werkzeuge: Rust 1.99 ist installiert. Es fehlen Android SDK/NDK, `adb`, `cargo-ndk` und die Android-Targets.

## Architektur

Cargo-Workspace mit zwei Crates und einem Gradle-Projekt:

```
dimuli/
├── Cargo.toml                 # workspace
├── crates/
│   ├── collage-core/          # reine Logik, keine UI-/Android-Abhängigkeit, voll testbar
│   └── dimuli-app/            # Slint-UI + Plattform-Schicht; lib (cdylib für Android) + bin (Desktop)
│       ├── ui/*.slint
│       └── src/platform/{mod.rs, desktop.rs, android.rs, native_events.rs}
└── android/                   # Gradle-Projekt: Manifest, Kotlin-Activity, ShareProvider, scripts/
```

Details zu Modulen, Datenmodell, Datenfluss und Grenzen: [`ARCHITECTURE.md`](ARCHITECTURE.md).

### Android-Integration
`cargo-apk` reicht hier nicht: Bildauswahl und Teilen brauchen `onActivityResult` bzw. Intents, und
`NativeActivity` leitet diese nicht an nativen Code weiter. Deshalb:
- Gradle-Projekt mit `MainActivity : NativeActivity` in Kotlin. Slint läuft über das Feature
  `backend-android-activity-06` (`native-activity`).
- **Bildauswahl:** System-Photo-Picker über `MediaStore.ACTION_PICK_IMAGES` und `onActivityResult`
  (`NativeActivity` ist keine AndroidX-`ComponentActivity`, daher kein Activity-Result-Contract). Kotlin kopiert die
  ausgewählten URIs nach `cacheDir/picked/img-<n>` (alles außer JPEG/PNG wandelt es dabei mit `ImageDecoder` um,
  Bilder über 64 MP bzw. 16 384 px werden verkleinert) und ruft `nativeImagesPicked(paths, failed)` auf; die nativen Funktionen
  registriert Rust per `RegisterNatives`. Rust übernimmt den Rest.
- **Speichern:** `MediaStore.Images` (`Pictures/dimuli`) mit `IS_PENDING`, ab API 29 ohne Speicherberechtigung.
- **Teilen:** Datei in `cacheDir/share`, eigener `ShareProvider` (ContentProvider ohne AndroidX) und `ACTION_SEND`
  mit Chooser. Erfolgreiches Teilen zeigt keine Meldung, nur Fehler.
- **Build:** Der Gradle-Task `buildRust` ruft `cargo ndk --platform 33 … build -p dimuli-app --lib --release` auf und legt
  `libdimuli.so` unter `android/app/src/main/jniLibs/` ab; Gradle baut daraus die APK. Er setzt
  `ANDROID_JAR=$ANDROID_HOME/platforms/android-37.0/android.jar`, sonst sucht Slints Build-Skript `platforms/android-33`.
  `-PrustAbis=x86_64` baut nur für den Emulator. Prüfskripte: `android/scripts/check-apk.sh` (16-KB-Alignment,
  genau die drei Medien-Berechtigungen, SDK-Stufen) und `android/scripts/smoke.sh` (installieren, starten, Zurück).
- Ziel-ABIs: `x86_64` (Emulator) und `arm64-v8a` (Geräte).

### Android-Versionen
| Einstellung | Wert |
|---|---|
| `minSdk` | **33** (Android 13) |
| `targetSdk` / `compileSdk` | 37 (Android 17, neueste stabile API-Stufe) |
| NDK | r30 (`30.0.16248370`) |
| Rust-Build | `cargo ndk --platform 33 …` |

Was daraus folgt:
- Photo Picker (`MediaStore.ACTION_PICK_IMAGES`, ab API 33 im System), MediaStore ohne Speicherberechtigung (ab API 29)
  und Teilen über den eigenen `ShareProvider` sind auf allen Zielgeräten vorhanden. Fallbacks für ältere Versionen sind nicht nötig.
- **Edge-to-Edge auf allen Versionen:** Ab Android 15 ist es Pflicht; auf Android 13/14 schaltet Kotlin es selbst ein
  (`setDecorFitsSystemWindows(false)`), damit die App überall gleich aussieht. Die App zeichnet unter Status- und
  Navigationsleiste. Slint 1.18 liest die Insets der Systemleisten und des Display-Ausschnitts selbst und stellt sie als
  `Window.safe-area-insets` bereit; `ui/app.slint` rückt den Inhalt damit ein.
- **16-KB-Speicherseiten:** Native Bibliotheken müssen 16-KB-aligned sein (Pflicht bei Google Play, ab Android 15
  auf Geräten möglich). NDK r28+ erledigt das standardmäßig; geprüft wird es mit `zipalign -c -P 16` bzw. im APK-Analyzer.
- **Predictive Back:** In der Kotlin-Activity wird der Zurück-Callback (`OnBackInvokedCallback`, ab API 33; im Manifest
  `android:enableOnBackInvokedCallback="true"`) an Rust weitergereicht: Im Editor geht es zurück zur Startansicht, auf der Startansicht wird die App geschlossen.
  Rust registriert den Callback erst nach `slint::android::init`, weil Slint ab API 34 einen eigenen registriert.
- HEIC/HEIF, WebP und (wo das Gerät es kann) AVIF wandelt Kotlin beim Kopieren mit `ImageDecoder` in JPEG bzw. PNG (bei
  Transparenz) um; Rust liest nur JPEG und PNG.
- **Lifecycle:** Konfigurationsänderungen (Drehen, Dunkelmodus, Schriftgröße …) erzeugen keine neue Activity (`configChanges`).
  Beendet das System die App mit offener Collage, zeigt der nächste Start einen Hinweis; eine Persistenz der Collage gibt es in v1 nicht.
- Emulator-Images (x86_64): Android 13 (API 33) als Minimum, Android 16 (API 36) und die neueste Version (API 37) für den Test „bis latest“.

## Umsetzung in Meilensteinen

**Reihenfolge der offenen Meilensteine (Besitzer, 15.12.2026):** 13 (Nachbesserungen; die Signier-Konfiguration in
Gradle ist schon da) → 14 (Auto-Collage) → 15 (bessere Bilderkennung) → 16 (Reisen und Motive; beide ergänzt am 18.12.2026) → 10 (Play Store). Das **Signieren für den Store** (Upload-Schlüssel
erzeugen, signiertes Release-AAB bauen und hochladen) ist der **allerletzte Schritt**, erst nach Abschluss von 16.

- [x] 0. **Plan festhalten:** Diesen Plan als `docs/PLAN.md` im Projekt ablegen und in `CLAUDE.md` darauf verweisen.
  Erledigte Meilensteine werden dort abgehakt.
- [x] 1. **Werkzeuge einrichten** (alles in WSL)
    - [x] Android cmdline-tools in `~/Android/Sdk`, dazu platform-tools, emulator, `platforms;android-37.0`,
      `build-tools;37.0.0`, NDK r30 (`ndk;30.0.16248370`)
    - [x] Emulator-Images Android 16 (API 36) und Android 17 (API 37), x86_64; AVDs `dimuli_api36` und `dimuli_api37`
    - [x] `rustup target add x86_64-linux-android aarch64-linux-android`, `cargo install cargo-ndk`
    - [x] `ANDROID_HOME`, `ANDROID_SDK_ROOT`, `ANDROID_NDK_HOME` und `PATH` in `~/.zshrc` eintragen (manuell)
    - [x] Benutzer zur Gruppe `kvm` hinzufügen (`sudo usermod -aG kvm $USER`), danach `wsl --shutdown` (manuell)
    - [x] Emulator-Start prüfen: `emulator -accel-check`, `emulator -avd dimuli_api36`
- [x] 2. **Workspace und collage-core** mit Unit-Tests: Baum, Vorlagen, Geometrie, Ziehen der Trennlinien, Cover-Transformation, Tauschen.
- [x] 3. **Desktop-UI mit Slint:** Bilder laden, Editor, Trennlinien, Verschieben/Zoomen, Tauschen, Einstellungen.
- [x] 4. **Export-Renderer** in collage-core mit Test (Pixelvergleich am Testbild); auf dem Desktop als Datei speichern.
- [x] 5. **Android-Schale:** Gradle-Projekt, Kotlin-Activity, JNI-Bridge, Photo Picker, MediaStore, Teilen; Lauf im Emulator
  (API 33, 36, 37; neues AVD `dimuli_api33`) und auf echten Geräten mit Android 14 und Android 16.
- [x] 6. **Feinschliff:** Lifecycle (Pause/Resume, Zustand halten), Performance mit großen Bildern, Fehlermeldungen in der UI.
    - [x] Review-Hinweise aus M3: Snapshot-Allokationen pro Zeigerereignis reduziert (Gesten-Schnellpfad aktualisiert nur
      geänderte Zeilen), kein 1-Frame-Flackern nach Formatwechsel (Leinwandgröße und Zeilen im selben Update),
      Vorschau wird einmal direkt in den Pixelbuffer kopiert, `DECODE_MAX_PIXELS` für Geräte auf 64 MP gesenkt,
      zusätzlich `DECODE_MAX_ALLOC` 256 MiB.
    - [x] Review-Hinweise aus M4: Render-Tests nutzen Ausgabegrößen bis 64 px; Desktop-„Teilen“ meldet
      „nicht verfügbar“, ohne vorher zu rendern.
- [x] 7. **CLAUDE.md aktualisieren:** `cargo-apk`-Befehle durch den `cargo ndk` + Gradle-Ablauf ersetzen und die Struktur ergänzen.
- [x] 8. **Mehr als 9 Bilder:** Raster-Generator in `templates`, der für jede Bildanzahl ein Layout erzeugt;
  `MAX_IMAGES` auf 36 angehoben (6x6; darüber verdecken die Trennlinien-Griffe zu viel der Felder). Speicher und Bedienbarkeit
  mit vielen Bildern im Emulator prüfen.
- [x] 9. **Nachbesserungen nach dem Gerätetest (OnePlus):** Kein Lade-Overlay, solange der Photo Picker offen ist
  (nur unsichtbare Eingabesperre); „Lädt…“ erst, wenn Kotlin die gewählten Bilder kopiert, und nur wenn Kopieren und
  Laden länger als 250 ms dauern. Lade-Punkt mittig zentriert. Standard-Abstand zwischen den Bildern 0
  (Außenrand unverändert 1 %).
- [ ] 10. **Veröffentlichung im Google Play Store (optional):** eigener Plan in [`STORE_PLAN.md`](STORE_PLAN.md).
- [x] 11. **Einstellungen (Zahnrad):** App-Standardwerte (Format, Abstand, Rand, Ecken, Hintergrund, Export-Größe und -Qualität) auf eigenem Bildschirm vom Start aus (Zahnrad), pro Installation gespeichert (`settings.txt`); Info-Bildschirm jetzt über die Einstellungen.
- [x] 12. **Filter und Anpassungen:** Neuer Umschalter „Stil | Filter“ im Editor mit Filter-Panel: 8 Presets (Original, Lebendig, Warm, Kühl, Vintage, Schwarzweiß, Sepia, Dramatisch) mit Vorschaubildern und Stärke 0–100 %, dazu 9 Regler (Helligkeit, Kontrast, Lichter, Schatten, Sättigung, Wärme, Tönung, Verblassen, Klarheit; Doppeltipp setzt einen Regler zurück; manuelle Änderung ergibt „Benutzerdefiniert“) für die ganze Collage; nur Bildpixel, Hintergrund und Abstände bleiben. Eine gemeinsame Filterfunktion `apply_adjustments` in `collage-core` für Vorschau und Export, Klarheit mit bildrelativem Radius (`DETAIL_SIGMA_REL` 0.005). Vorschau live: ein Bild pro kurzlebigem Hintergrund-Thread, neuester Reglerstand gewinnt; „Vorher“ gedrückt halten zeigt das Original. Der Filter wird nicht gespeichert, jede neue Collage beginnt mit „Original“. Presetwerte und Reglerstärken vom Besitzer in 09-08 so bestätigt. Emulator-Messung (9 und 36 Fotos): Filter nach 2,4–3,4 s fertig, `VmHWM` unter 620 MB, kein ANR. Vom Besitzer am 2026-12-12 auf Desktop und Emulator abgenommen; Fingertest auf dem echten Handy nicht erfolgt (Gerät nicht angeschlossen).
- [x] 13. **Nachbesserungen und Release-Vorbereitung:** Signierter Release-Build (Schlüssel außerhalb des Repos über `android/keystore.properties` oder `DIMULI_*`-Umgebungsvariablen; ohne Signaturdaten bricht der Build mit klarer Meldung ab), R8 mit Ressourcen-Verkleinerung und Keep-Regeln für die JNI-Brücke, nicht debuggable; `buildRust` wird bei unveränderten Quellen übersprungen. Der Filter springt auf „Original“, wenn alle Regler von Hand wieder neutral sind. Kann die JNI-Brücke nicht registriert werden, schließt sich die App mit Log-Eintrag. „Zurück“ im Editor behält Auswahl und Collage; der Start zeigt dann die Auswahl mit Entfernen-Knöpfen, „Bilder hinzufügen“ (Photo Picker, hängt an, danach Editor), „Collage bearbeiten“ und „Neue Collage“ (mit Rückfrage). Teilen-Dialog: Innenabstand für „Speichern und teilen“, Knöpfe untereinander, wenn sie nicht nebeneinander passen. Bildschirmleser (TalkBack) zurückgestellt, bis Slint Android-Barrierefreiheit liefert. Vom Besitzer am 2026-12-18 abgenommen (Version 0.1.1 auf dem OnePlus, alle Funktionen geprüft). Der Upload-Schlüssel folgt in Phase 11.
- [x] 14. **Auto-Collage:** Vorschläge aus der Galerie (mit Erlaubnis) nach 17 Kriterien (Tag, Ereignis, Ort, An diesem Tag, Reise, Feiertage, Favoriten, Farbthema …) als Mini-Vorschau; 2–3 automatisch auf dem Start, weitere über einen Kriterienkatalog. Eigener Plan in [`AUTO_COLLAGE_PLAN.md`](AUTO_COLLAGE_PLAN.md). Vom Besitzer am 2026-12-18 abgenommen (Version 0.1.1 auf dem OnePlus).
  - Umgesetzt (Phase 10.1), Abnahme durch den Besitzer erfolgt: Erklärbildschirme und zwei getrennte Zustimmungen, Start-Abschnitt mit Karten, Katalog mit 17 Kriterien, Scanner für Android, Vorschläge mit 3–9 Fotos, mehrere Selfie-Vorschläge. Die Bildkriterien sind mit eigenen Fotos des Besitzers kalibriert (18.12.2026).
  - Geprüft: Unit-Tests, Berechtigungs-Matrix auf API 33/36/37, Messung mit 3000 Fotos (erste Vorschläge ~1,3 s; voller Scan 29–35 s, knapp über dem Ziel von 30 s und vom Besitzer akzeptiert), Lauf auf dem OnePlus mit 9347 Fotos, Code-Review.
- [x] 14a. **GitHub Actions (Zwischenphase 10.1.1):** Pushes auf `main` führen Formatprüfung, Clippy und alle Rust-Tests aus. Versions-Tags wie `v0.2.0` bauen nach den Tests eine geprüfte Debug-APK für ARM64 und x86-64 und hängen sie als APK-Download an das GitHub Release an. Zusätzlich ist die Datei als Workflow-Artefakt verfügbar. Beide GitHub-Läufe und der Release-Download für `v0.2.0` wurden erfolgreich geprüft.
- [x] 15. **Bessere Bilderkennung auf dem Gerät** (Besitzer, 18.12.2026; GSD-Phase 10.2): Ein modernes Modell ersetzt den alten `FaceDetector` von Android, der beim Test mit echten Fotos viele Gruppenfotos nicht erkannt hat.
  - Ziel: Gruppenfotos und Selfies zuverlässig erkennen; echte Landschaften von anderen Motiven (z. B. einem Reifen) unterscheiden. Danach kann der neutrale Titel „Farbige Momente“ wieder durch „Landschaften“ ersetzt werden, wo er stimmt.
  - Bedingungen: läuft vollständig auf dem Gerät, keine `INTERNET`-Berechtigung, keine Telemetrie, keine Personenerkennung.
  - Vorab klären: Bibliothek und Modell (Lizenz, App-Größe, 16-KB-Alignment, Scan-Zeit). Neue Abhängigkeiten nur nach Freigabe durch den Besitzer. Abnahme mit eigenen Fotos auf dem Telefon.
  - Vom Besitzer am 22.12.2026 abgenommen (Version 0.3.0). Umsetzung (Phase 10.2): `tract-onnx` mit YuNet (Gesichter) und einer Kaskade aus MobileNetV4-small und TinyCLIP (Naturwert) in Rust, für Android und Desktop; „Farbige Momente“ geteilt in „Gruppenfotos“ und „Landschaften“; Analyse-Ergebnisse nach Zustimmung gespeichert, mit Löschregeln und ohne Backup; ruhige Startkarten und Fortschrittszeile; große Vorschau vor dem Editor.
  - Geprüft: Unit-Tests, Emulator mit 3000 Fotos (Neustart ohne erneute Analyse), OnePlus 9 Pro mit echter Galerie (962 Fotos in 21,2 s, Spitze 365 MB), Release-APK +36,1 MB, Code-Review; die Einstellungen der Erkennung hat der Besitzer nach Sichtprüfung übernommen (22.12.2026). Limits: Erstscan 180 s, APK-Zuwachs +40 MB. **Nicht gemessen:** Präzision und Trefferquote (D-20).
- [x] 16. **Vorschläge für Reisen und Motive** (Besitzer, 18.12.2026; GSD-Phase 10.3, baut auf 15 auf): Kriterien wie „Reisen“ und „In den Bergen“ sollen Vorschläge zeigen, statt leer zu bleiben.
  - Ziel: „Reisen“ und „In den Bergen“ verbessern, „Am Strand“ neu, weitere passende Motive prüfen. Motive auch am Bildinhalt erkennen, nicht nur an GPS und Höhe. Gibt es keine passenden Fotos, bleibt ein Kriterium leer. Es gelten die Bedingungen aus 15.
  - Vom Besitzer am 24.12.2026 abgenommen („ok passt so“, Version 0.4.0). Umgesetzt: Motive am Bildinhalt für „In den Bergen“ (auch ohne GPS), „Am Strand“, „In der Stadt“, „Seen & Flüsse“, „Wald & Natur“, „Tiere“, „Essen & Getränke“ und „Abendstimmung“ (Bild oder Sonnenstand), Gruppen ab 3 Fotos (Ausflug vor Monat); GPS und Bilderkennung für die ganze Bibliothek (zuerst die letzten 24 Monate, der Rest im Hintergrund); die Grenze von 180 s für den Erstscan gilt nicht mehr. Schwellen nach Sichtprüfung: 0,90, Tiere und Essen & Getränke 0,80.
  - Gemessen (24.12.2026, Debug-Builds): OnePlus 9 Pro mit 9349 Fotos: erster Scan 50,8 s (952 Fotos), erste Vorschläge 0,5 s, übrige Orte 15,3 s, ältere Fotos einmalig 569 s, Neustart ohne neue Analyse, Spitzenspeicher 361–369 MB, einmal 462 MB (Grenze 400 MB; Ursache offen, vom Besitzer vorerst hingenommen). Emulator API 36 mit 3000 Testfotos: 2986 analysiert, 275,8 s, Spitze 315 MB, kein ANR; erste Vorschläge nach Neustart 2,5 s (Ziel 2 s dort verfehlt). Starttest auf API 33/36/37, Widerruf der Berechtigungen auf dem Emulator, Unit-Tests.
  - **Nicht geprüft:** Präzision und Trefferquote der Motive; signierte Release-APK (Grösse, Start), verschoben in die Phase Signierung/Play Store (Phase 11); Entzug einer Berechtigung bei offener Vorschau; Teilzugriff mit einzelnen Fotos; Katalog über alle Motive auf API 33/37; neuer Text zu den Ortsdaten auf dem Gerät; die letzten Korrekturen an der Hintergrundanalyse ohne erneutes Code-Review.
- [x] 17. **Ortsnamen mit OpenStreetMap** (Besitzer, 21.12.2026; GSD-Phase 10.4, baut auf 16 auf; für später, blockiert den Play Store nicht): Vorschläge mit Ortsbezug zeigen den Ortsnamen, z. B. „Grindelwald · Juli 2026“ statt „Gleicher Ort · Juli 2026“.
  - Foto-Koordinaten bleiben auf dem Gerät. Das Schweizer Ortsverzeichnis ist mitgeliefert. Namen erscheinen bei „Gleicher Ort“, „Reisen“ und „Immer wieder hier“. Bei uneindeutiger Zuordnung bleibt der bisherige Titel.
  - Einzelne Länder, Kontinente und die Welt sind als optionale Ortsdaten vorgesehen. Die Einstellungen zeigen Grösse und Updates. Download, Update und Löschen werden manuell ausgelöst. Alle Pakete verwenden dieselben Ortsarten inklusive benannter Weiler.
  - Die Paketverwaltung wird zuerst lokal geprüft. Der vollständige Katalog (216 Länder, 68 MB) ist als Testbereitstellung geprüft; Hosting und Produktionskatalog stehen aus. Rund 500 KB sind ein flexibler Richtwert für den Zuwachs des initialen Release-APKs.
  - Vom Besitzer am 29.12.2026 auf dem OnePlus 9 Pro abgenommen (Version 0.5.0). Erste Vorschläge dort nach 0,8 s (9349 Fotos), im Emulator mit installierten Weltpaketen nach rund 1,3 s. Release-APK +850 KB. Paket-Download, Update und Löschen sind nur im Emulator mit einem Testserver geprüft.
  - **Offen:** Hosting, Produktionskatalog und Bedienung der Downloads (Meilenstein 18); Release-APK auf einem Gerät (Phase 11). Einzelnachweise: `.planning/phases/10.4-place-names-from-openstreetmap/10.4-MEASUREMENTS.md`.
- [ ] 18. **Ortsdaten in der App laden** (Besitzer, 29.12.2026; GSD-Phase 10.5, Version 0.5.1): Die Auswahl weiterer OpenStreetMap-Daten (Länder, Kontinente, Welt) erscheint in den Einstellungen der ausgelieferten App. Die Auswahl ist seit Meilenstein 17 eingebaut, bleibt ohne Paketadresse aber ausgeblendet.
  - Umfang: Pakete nach Freigabe unter `https://dimuli.dstaeheli.ch/places` veröffentlichen (Tag `maps-JJJJ-MM-TT`), Paketadresse in allen Builds, installierte Länder kennzeichnen, Rückfrage vor grossen Downloads, Fortschritt und Abbruch, Prüfung auf dem Telefon.
  - Die Schweiz ist nicht mehr in der App enthalten, sondern ein Paket wie jedes andere (Besitzer, 29.12.2026; ersetzt die Angabe bei Meilenstein 17). Der Katalog umfasst damit 217 Länder und 69 MB. Nach dem Update von 0.5.0 gibt es Schweizer Ortsnamen erst, wenn das Paket geladen ist.
  - „Ortsdaten verwalten“ hat keinen eigenen Abschnitt für installierte Länder. Kontinente und Welt zeigen „Nicht geladen“, „Teilweise installiert“ oder „Installiert“.

## Versionierung

Die Version folgt den Meilensteinen und dem, was umgesetzt wurde (Besitzer, 18.12.2026):

- **Neue Funktionen** (Meilenstein abgenommen): mittlere Stelle erhöhen, z. B. 0.1.0 → 0.2.0.
- **Nur Korrekturen** zwischen zwei Meilensteinen: letzte Stelle erhöhen, z. B. 0.2.0 → 0.2.1.
- **Reine Doku- oder Planungsänderungen:** keine neue Version.
- `versionCode` steigt bei jeder neuen Version um 1.

Vorgesehen: 0.2.0 nach Meilenstein 14, 0.3.0 nach 15, 0.4.0 nach 16, 1.0.0 für den Play Store. Die Version steht in `Cargo.toml`
(Info-Bildschirm) und in `android/app/build.gradle.kts` (`versionName`, `versionCode`); beide werden zusammen geändert. Info-Bildschirm und Start-Log hängen den Git-Commit an, z. B. „0.3.0 (f141d97)“ (`-dirty` bei uncommitteten Änderungen; ohne Git nur die Version). 0.3.0 wurde am 22.12.2026 auf Wunsch des Besitzers vor der Abnahme von Meilenstein 15
gesetzt, um das Update der App zu prüfen; 0.3.1 folgte am selben Tag nach der Abnahme (Git-Hash im Info-Bildschirm, „Fotos neu analysieren“).
0.4.0 (`versionCode 6`) folgte am 24.12.2026 nach der Abnahme von Meilenstein 16.
0.4.1 (`versionCode 7`) folgte am selben Tag auf Wunsch des Besitzers mit dem endgültigen App-Icon und der Kachelübersicht „Mehr Vorschläge“.
0.4.2 (`versionCode 8`) folgte am selben Tag für den ersten signierten Release-Build über GitHub Actions; an der App selbst änderte sich nichts.
0.5.0 (`versionCode 9`) folgte am 29.12.2026 nach der Abnahme von Meilenstein 17.
0.5.1 (`versionCode 10`) folgte am selben Tag auf Wunsch des Besitzers mit den Downloads der Ortsdaten (Meilenstein 18), vor dessen Abnahme.
0.5.2 (`versionCode 11`) folgte am selben Tag auf Wunsch des Besitzers mit der gruppierten Einstellungsseite und der Unterseite „Standard für Collagen“.

## Wichtige Abhängigkeiten
`slint` (+ `slint-build`), `image`, `tract-onnx` (Bilderkennung, ohne Standard-Features), `jni`, `android_logger`, `log`, `thiserror`; nur auf dem Desktop: `env_logger`.

Desktop-Bildauswahl ohne Dateidialog: Bilder werden als Argumente übergeben (`cargo run -p dimuli-app -- a.jpg b.jpg`).
Grund: `rfd` bräuchte unter WSL GTK3 bzw. ein xdg-Portal.

### Lizenz Slint
dimuli nutzt Slint unter der **Slint Royalty-free License 2.0**. Bedingung: Die App zeigt eine Slint-Attribution
(Widget `AboutSlint` oder „Made with Slint“-Badge), in dimuli auf dem Info-Bildschirm (Zahnrad auf dem Start → Einstellungen → Info).

## Verifikation
- `cargo test -p collage-core`: Vorlagen, Geometrie (keine Überlappung, Abstände stimmen), Ziehgrenzen,
  Cover-Begrenzung, Export-Pixeltest.
- `cargo run -p dimuli-app`: kompletter Ablauf auf dem Desktop (Bilder wählen, anordnen, exportieren, Datei öffnen).
- `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check`.
- Emulator (API 33, API 36 und neueste API 37): APK mit `adb install` installieren und durchspielen. Zusätzlich prüfen: Inhalte
  werden nicht von System-Leisten verdeckt, Zurück-Geste funktioniert, 16-KB-Alignment besteht. Ablauf: Photo Picker mit 3–5 Bildern, Trennlinien ziehen,
  zoomen, tauschen, in die Galerie speichern (in Google Fotos prüfen), Teilen-Dialog öffnen,
  App pausieren und fortsetzen. Viele Bilder (12 und 25 im Emulator, 36 auf dem Desktop). Große Fotos (50/80 MP) sowie HEIC/WebP laden und speichern; Hinweis nach einem Neustart
  durch das System prüfen. Logs mit `adb logcat -s dimuli`.
  Auswahl bearbeiten im Emulator (API 33/36/37: Zurück behält, Entfernen, Hinzufügen mit Duplikat, Neue Collage, Cache danach leer), Neustart-Hinweis nach Prozessende, 9 + 27 Fotos (Speicher), Release-APK mit Test-Schlüssel (check-apk, Smoke, Speichern/Teilen).
  Filter mit 9 und 36 Fotos im Emulator (Live-Regler, Vorher/Nachher, Doppeltipp, Speicher), Gerät mit dem Finger.
