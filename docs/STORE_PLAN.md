# Plan: dimuli im Google Play Store veröffentlichen

Stand: 24.12.2026. Entwurf; umgesetzt sind bisher nur die mit „Erledigt“ markierten Punkte. Die Play-Regeln ändern sich laufend; vor jedem Schritt
die offizielle Play-Console-Hilfe prüfen.

## Ausgangslage

| Thema | Stand in dimuli | Für den Store |
|---|---|---|
| `applicationId` | `ch.staeheli.dimuli` | bleibt für immer die Store-Identität |
| `targetSdk` / `minSdk` | 37 / 33 | Play verlangt seit 31.08.2026 mindestens API 36 → erfüllt |
| Berechtigungen | Drei Medienberechtigungen auf Wunsch (`READ_MEDIA_IMAGES`, `READ_MEDIA_VISUAL_USER_SELECTED`, `ACCESS_MEDIA_LOCATION`) plus `INTERNET` für optionale Ortsdatenpakete von GitHub Pages unter `dimuli.dstaeheli.ch`; die Paketliste wird beim Öffnen von „Ortsdaten verwalten“ abgerufen. `check-apk.sh` prüft die genaue Menge. | Erklärung zur Foto-Berechtigung in der Play Console nötig. Angaben zum Paketserver vor Veröffentlichung prüfen (S4). |
| 16-KB-Seiten | erfüllt (`check-apk.sh`) | Pflicht für native Bibliotheken |
| Build | Debug-APK sowie signierte Release-APK und AAB mit eigenem Upload-Schlüssel (lokal gebaut am 24.12.2026) | Release-**AAB**, eigener Upload-Schlüssel |
| Version | `versionCode 10`, `versionName 0.5.1` | jede Store-Version braucht einen höheren `versionCode` |
| Icon | endgültiges Icon (adaptiv, mit einfarbiger Variante) | 512×512-PNG liegt in `design/icon/play-store-512.png` |
| Slint-Lizenz | Royalty-free 2.0, `AboutSlint` auf dem Info-Bildschirm (Zahnrad auf dem Start → Einstellungen → Info) | Attribution vorhanden; bleibt Pflicht |
| Lizenz eigener Code | Apache-2.0 (`LICENSE`, `Cargo.toml`), festgelegt am 16.11.2026 | erledigt |
| Remote-Repo | GitHub (`mistadave/dimuli`) | nötig nur, falls Quellcode/Datenschutzseite öffentlich sein sollen |

## Entscheidungen vorab (Besitzer)

1. **Kontoart:** Privatkonto (einfacher, aber Pflicht-Test mit 12 Testern über 14 Tage) oder
   Organisationskonto (kein Pflicht-Test, braucht aber eine Firma mit D-U-N-S-Nummer).
2. **Name im Store:** „dimuli“ allein oder mit Zusatz („dimuli – Collage“); vorher Markenkonflikte prüfen.
3. **Sprachen:** Die App ist deutsch. Store-Eintrag nur Deutsch oder zusätzlich Englisch
   (dann auch App-Texte in `texts.rs` übersetzen?).
4. **Preis und Länder:** Vorschlag kostenlos, ohne Werbung, ohne In-App-Käufe, alle Länder.
5. **Quellcode öffentlich?** Bestimmt, wo Datenschutzerklärung und Lizenzhinweise liegen (z. B. GitHub Pages).
6. **Tester:** Wer sind die 12 Tester für den geschlossenen Test (nur bei Privatkonto)?

## Meilensteine

### S1. Entwicklerkonto
- Konto in der Play Console anlegen, einmalige Gebühr (25 USD), Identität per Ausweis verifizieren.
- Kontaktdaten: Die E-Mail-Adresse wird im Store öffentlich angezeigt, ggf. eine eigene Adresse anlegen.
- Bei Organisationskonto: D-U-N-S-Nummer beantragen (kann Wochen dauern).

### S2. Release-Build

> **Reihenfolge:** Upload-Schlüssel erzeugen und das signierte Release bauen ist der allerletzte Schritt des
> Projekts, erst nach den Meilensteinen 14 (Auto-Collage, [`AUTO_COLLAGE_PLAN.md`](AUTO_COLLAGE_PLAN.md)), 15 und 16. Die
> Signier-Konfiguration in Gradle (unten „Erledigt“) bleibt davon unberührt.
- Upload-Schlüssel erzeugen (einmalig, Passwörter werden interaktiv abgefragt), **außerhalb des Repos**:
  ```sh
  mkdir -p ~/Documents/security/dimuli
  keytool -genkeypair -v -keystore ~/Documents/security/dimuli/dimuli-upload.jks -alias dimuli-upload \
    -keyalg RSA -keysize 4096 -validity 10000
  ```
  Schlüsseldatei und Passwörter im Passwortmanager sichern plus Offline-Kopie. Ohne den Schlüssel keine Updates
  (Zurücksetzen über den Google-Support ist möglich, aber mühsam).
- **Erledigt:** Signierung in Gradle. Die Signierdaten stehen entweder in `android/keystore.properties`
  (git-ignoriert; Vorlage `android/keystore.properties.example` mit `storeFile`, `storePassword`, `keyAlias`,
  `keyPassword`) oder in den Umgebungsvariablen `DIMULI_STORE_FILE`, `DIMULI_STORE_PASSWORD`, `DIMULI_KEY_ALIAS`,
  `DIMULI_KEY_PASSWORD`. Ohne vollständige Daten stoppen `assembleRelease`/`bundleRelease` früh mit einer Meldung
  (vor dem Rust-Build). Nie ins Repo einchecken.
- **Erledigt:** `android/scripts/build-release.sh` als Alternative ohne Passwort in Datei oder Shell-Historie: fragt
  es am Terminal ab, prüft Passwort und Alias mit `keytool`, baut APK und AAB (ohne Gradle-Daemon und
  Configuration Cache) und führt `check-apk.sh` aus. Schlüsseldatei: `-k <datei>`, `DIMULI_STORE_FILE` oder
  `~/Documents/security/dimuli/dimuli-upload.jks`; Alias: `DIMULI_KEY_ALIAS` oder `dimuli-upload`. Bricht ab,
  solange `android/keystore.properties` existiert.
- **Erledigt:** CI (`.github/workflows/ci.yml`, Job `release-apk`) baut bei einem Versions-Tag das signierte APK und
  AAB und hängt sie samt `mapping.txt` an das GitHub Release. Dafür braucht es die Repository-Secrets
  `DIMULI_KEYSTORE_BASE64` und `DIMULI_STORE_PASSWORD` (Einrichtung: `README.md`, „GitHub Actions“). Der
  Upload-Schlüssel liegt damit auch bei GitHub.
- **Erledigt:** R8 (Code- und Ressourcen-Shrinking) mit Keep-Regeln für die JNI-Brücke
  (`android/app/src/main/keepRules/jni-bridge.keep`); Release ist nicht debugbar. Jede Kotlin-Methode, die Rust
  per Namen aufruft, muss `public` sein.
- Release bauen und prüfen:
  ```sh
  android/gradlew -p android assembleRelease    # android/app/build/outputs/apk/release/app-release.apk
  android/gradlew -p android bundleRelease      # android/app/build/outputs/bundle/release/app-release.aab
  android/scripts/check-apk.sh android/app/build/outputs/apk/release/app-release.apk   # braucht beide ABIs
  android/scripts/smoke.sh -u -s <SERIAL> android/app/build/outputs/apk/release/app-release.apk
  ```
  `-u` deinstalliert zuvor die App; nötig beim Wechsel von einer Debug-Installation (anderer Schlüssel).
  Der erste Release-Build braucht Netz (Lint-Abhängigkeiten werden geladen).
- `android/app/build/outputs/mapping/release/mapping.txt` **pro veröffentlichter Version archivieren**, sonst sind
  Absturzberichte des obfuskierten Codes nicht lesbar.
- `bundleRelease` erzeugt ein **AAB** mit `arm64-v8a` (Gerät) und `x86_64`; Play liefert pro Gerät nur die passende ABI.
- **Erledigt:** Rust-Release-Profil (`lto = "fat"`, `codegen-units = 1`, `opt-level = "s"` für die Laufzeit-Crates der
  Bilderkennung). Die Startzeit vorher/nachher ist nicht gemessen.
- **Offen aus Phase 10.3** (Besitzer, 24.12.2026: in die Phase Signierung/Play Store, Phase 11, verschoben): die
  signierte Release-APK dieses Stands bauen und prüfen (`check-apk.sh` mit Größengrenze, Installation und Start).
- Größengrenze: das Release-APK darf höchstens 77 271 799 Byte groß sein (`check-apk.sh`, Zuwachs höchstens 40 MB durch die
  Erkennung; zuletzt gemessen 74 862 375 Byte am 24.12.2026, Version 0.4.1).
- Native Debug-Symbole für Play bereitstellen, damit Abstürze in Android vitals lesbar sind.
- `check-apk.sh` erweitern oder `bundletool` nutzen, damit Alignment, Berechtigungen und SDK-Stufen auch für das
  AAB geprüft werden.
- `versionCode`-Schema festlegen (z. B. fortlaufend), `versionName` auf `1.0.0`.
- **Play App Signing** aktivieren (Standard): Google verwaltet den App-Signaturschlüssel, wir nur den Upload-Schlüssel.

### S3. App fertigstellen
- **Erledigt:** endgültiges Icon (adaptiv: Vorder-, Hintergrund und einfarbige Variante) und das 512×512-PNG für den Store
  (`design/icon/play-store-512.png`); Vorlage ist `design/icon/icon.png`.
- Anzeige „Über“ bzw. Lizenzen: **erledigt** (Stand: Info-Bildschirm über Zahnrad → Einstellungen mit `AboutSlint`, Version und allen
  Lizenztexten; Rust-Crates per `scripts/update-licenses.sh` (`cargo-about`), Slint/Skia/Kotlin von Hand in
  `crates/dimuli-app/licenses/`, siehe `docs/ARCHITECTURE.md`). Die Lizenzen der Modellgewichte (YuNet und TinyCLIP MIT,
  MobileNetV4 Apache-2.0) sind dort und in `crates/dimuli-app/models/LICENCES.txt` enthalten.
- Erledigt (16.11.2026): eigener Code unter Apache-2.0 (`LICENSE`, `license = "Apache-2.0"` in `Cargo.toml`).
- Abschließender Gerätetest auf API 33/34/36/37 (Emulator) und auf dem OnePlus; Speicher mit 36 Bildern.

### S4. Rechtliches und Formulare in der Play Console
- **Datenschutzerklärung** (öffentliche URL, Pflicht für alle Apps): Bilder und Koordinaten bleiben auf dem Gerät. Paketserver ist GitHub Pages unter `dimuli.dstaeheli.ch`. Er erhält die Anfrage für die Paketliste beim Öffnen von „Ortsdaten verwalten“ und die Anfragen für die Länderdateien, die der Nutzer lädt. GitHub speichert die IP-Adresse; die Anfrage zeigt den Android-Standard-`User-Agent` (Android-Version, Gerätemodell, Build) und, welche Länder geladen werden, sonst keine Angaben zu Fotos oder Orten. Die Verarbeitung durch GitHub vor Veröffentlichung in der Datenschutzerklärung dokumentieren. Die Datenschutzerklärung muss zum Text der Foto-Erklärung in der App passen: Fotos und Ergebnisse verlassen das Gerät nie, Internet nutzt die App nur für Ortsdaten: für die Paketliste beim Öffnen von „Ortsdaten verwalten“ und für die Daten, die der Nutzer lädt.
- **Datensicherheit** (Data safety): Die Angaben anhand der Konfiguration des Paketservers vor Veröffentlichung prüfen.
- **Fakten zur Auto-Collage** für Datenschutzerklärung und Formular:
  - Vorschläge und Ortsnamensuche werden auf dem Gerät verarbeitet. Die Internetverbindung dient der Paketliste und den vom Nutzer gewählten Ortsdaten-Downloads und Updates.
  - Zugriff nur auf Wunsch, nach einem eigenen Erklärbildschirm; die App funktioniert auch ohne.
  - Gelesen werden Aufnahmezeit, Größe, Favoriten-Markierung, Albumname, Objektivname und kleine Vorschaubilder für Farben,
    Motive und Gesichter (Anzahl und Größe, keine Personenerkennung), von der ganzen Bibliothek. Natur- und Motivwerte
    (z. B. Berg, Strand, Tiere, Essen) berechnen Modelle in der App. GPS wird nur nach einer zweiten, getrennten
    Zustimmung gelesen; Motive funktionieren auch ohne.
  - Nach Zustimmung speichert `analysis.bin` je Foto ID, Änderungsstempel, Größe, Gesichtszahl und -fläche, neun Motivwerte,
    Farbwerte, Kameraangabe und Zeitzonen-Abstand; `locations.bin` nur mit Ortszustimmung Aufnahmeort und Höhe. Beides nur
    im App-Speicher, ohne Backup und Geräteübertragung, jederzeit löschbar.
  - Gelöscht wird: beides beim Ausschalten der Vorschläge und beim Entzug des Fotozugriffs (spätestens beim nächsten Start),
    die Orte beim Ausschalten der Ortsdaten oder Entzug des Ortsrechts. Bei „Nur ausgewählte Fotos“ entfernt der nächste
    vollständige Scan die Einträge abgewählter Fotos. Daneben bleiben Einstellungen und Zustimmungen gespeichert. Vorschaubilder
    liegen vorübergehend im App-Cache; sie werden beim nächsten App-Start und beim Ausschalten der Vorschläge gelöscht.
  - Die Paketverwaltung sendet weder Fotos noch Foto-Koordinaten an den Server.
- **Foto- und Video-Berechtigungen:** Erklärung in der Play Console ausfüllen, warum `READ_MEDIA_IMAGES` nötig ist (Vorschläge brauchen die ganze
  Galerie, der Photo Picker reicht dafür nicht). Aktuelle Regel vorher prüfen.
- **Inhaltseinstufung** (IARC-Fragebogen): ohne problematische Inhalte → niedrigste Stufe.
- **Zielgruppe:** ab 13 bzw. 18 Jahren, nicht für Kinder (sonst gilt die strengere Familienrichtlinie).
- **Werbung:** nein. **App-Zugriff:** keine Anmeldung nötig.
- Weitere Erklärungen nach Aufforderung der Console (z. B. Regierungs-App: nein, Finanzfunktionen: nein).

### S5. Store-Eintrag
- Titel (max. 30 Zeichen), Kurzbeschreibung (max. 80), ausführliche Beschreibung (max. 4000).
- Grafiken: App-Icon 512×512 (`design/icon/play-store-512.png`), Feature-Grafik 1024×500, mindestens 2 Handy-Screenshots
  (z. B. Startbildschirm, Editor mit Collage, Einstellungen, Export); optional Tablet-Screenshots.
- Kategorie: Fotografie. Kontakt-E-Mail, optional Website.

### S6. Testen in der Play Console
1. **Interner Test** (bis 100 Tester, sofort verfügbar): AAB hochladen, Installation aus dem Store prüfen,
   Pre-Launch-Bericht (automatische Tests auf Google-Geräten) auswerten.
2. **Geschlossener Test** (nur Privatkonto Pflicht): mindestens 12 Tester, durchgehend 14 Tage eingeschrieben.
   Die Frist beginnt erst nach Googles Freigabe der Testversion. Tester um echtes Feedback bitten; Rückmeldungen und
   Fixes dokumentieren, weil der Antrag auf Produktionszugang danach fragt.
3. Fehler aus Tests und Android vitals beheben, neue Testversionen hochladen (`versionCode` erhöhen).

### S7. Veröffentlichung
- Produktionszugang beantragen (Fragebogen zum Test), Prüfung durch Google abwarten (einige Tage).
- Produktion mit **gestaffeltem Rollout** (z. B. 20 % → 100 %), Absturzrate in Android vitals beobachten.
- Danach: jährliche Anhebung von `targetSdk` (Play-Vorgabe jeweils bis Ende August) einplanen.

## Zeitbedarf (grob)

| Schritt | Dauer |
|---|---|
| S1 Konto + Verifizierung | 1–3 Tage (Organisation: Wochen) |
| S2–S5 Build, App, Formulare, Eintrag | 1–2 Wochen Arbeit |
| S6 geschlossener Test | mind. 14 Tage + Freigaben |
| S7 Prüfung Produktion | einige Tage |
| **Gesamt** | **etwa 4–6 Wochen** |

## Risiken

- **12 Tester über 14 Tage** zu finden ist für Einzelentwickler die größte Hürde; Tester müssen ein Google-Konto
  haben und eingeschrieben bleiben.
- **Ablehnung wegen `READ_MEDIA_IMAGES`** (D-20): Google erlaubt die Berechtigung nur Apps, deren Kernfunktion breiten Zugriff auf die Galerie braucht. Der
  Besitzer hat sich am 15.12.2026 trotzdem für eine einzige Variante mit Auto-Collage entschieden. Bei einer Ablehnung bleibt als Ausweg eine Store-Variante
  ohne Auto-Collage.
- **APK-Größe und Speicher:** Die Bilderkennung bringt rund 36 MB und mehr Speicherbedarf (gemessen 365 MB Spitze beim
  Scan auf dem OnePlus 9 Pro in Phase 10.2, in 10.3 361–369 MB und einmal 462 MB); auf schwachen Geräten ist sie nicht gemessen.
- **Upload-Schlüssel verlieren** → Updates blockiert, bis der Support ihn zurücksetzt.
- **Speicher auf schwachen Geräten:** Play verteilt an viele Geräte; Absturzrate in Android vitals beobachten
  (Dekodiergrenzen 64 MP / 256 MiB gelten bereits).
- **Namensgleichheit** mit bestehenden Apps oder Marken.
- **Regeländerungen** bei Google (z. B. zusätzliche Prüfungen beim geschlossenen Test); vor dem Start prüfen.
