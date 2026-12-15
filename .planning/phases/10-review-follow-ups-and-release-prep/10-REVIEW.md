## Review: Phase 10 – Review-Follow-ups und Release-Vorbereitung (Diff gegen f1e5051, uncommitted)

**Ergebnis:** ⚠️ freigegeben mit Auflagen (kein kritischer Befund, zwei Warnungen, mehrere Hinweise)

### Automatische Prüfungen
| Prüfung | Ergebnis |
|---|---|
| fmt (`cargo fmt --all -- --check`) | ✅ sauber |
| clippy (`--workspace --all-targets -D warnings`) | ✅ keine Warnungen |
| test (`cargo test --workspace`) | ✅ 152 (collage-core) + 327 (dimuli-app) bestanden, 0 fehlgeschlagen |
| Android-Clippy (`cargo ndk -t x86_64 … clippy -p dimuli-app --lib`) | ✅ sauber (NDK r30 vorhanden) |
| cargo audit | nicht installiert, übersprungen |
| Gradle / Gerät | nicht ausgeführt. Release-Build und Keep-Regel anhand der vorhandenen Artefakte geprüft (`android/app/build/outputs/mapping/release/`) |

### Befunde

#### 🔴 Kritisch
keine

#### 🟠 Wichtig

1. **`confirm_new_collage` verwirft ohne offene Rückfrage** – `crates/dimuli-app/src/state.rs:1122` (Aufruf aus `controller.rs`, `on_new_collage_confirmed`)
   Problem: `confirm_new_collage()` ruft `discard_collage()` ohne Prüfung. Es prüft weder `self.confirm_new_collage` noch Start-Screen, Collage oder Busy. Die Anforderung „Neue Collage nur hinter dem Dialog“ ist damit nur durch die UI gesichert und nicht durch den Zustand.
   Szenario: Die Zurück-Geste schließt den Dialog (`request_back` setzt das Flag auf `false`). Trifft ein Tipp auf „Verwerfen“ aus demselben Event-Batch danach ein, verwirft der Callback Collage und alle Bilder, obwohl der Nutzer abgebrochen hat. Das Fenster ist sehr schmal (Vermutung, nicht reproduziert). Der Effekt ist aber Datenverlust ohne Rückfrage, und `remove_image` und `discard_collage` teilen sich den Pfad.
   Vorschlag:
   ```rust
   pub(crate) fn confirm_new_collage(&mut self) {
       if !self.confirm_new_collage { return; }
       self.discard_collage();
   }
   ```
   Einige Tests rufen `confirm_new_collage()` ohne vorheriges `request_new_collage()` auf (z. B. `state.rs:2338`, `2439`, `3143`). Sie müssten zuerst `request_new_collage()` aufrufen. Dazu einen Test „confirm ohne offenen Dialog ändert nichts“ ergänzen.

2. **Gradle: eine unvollständige `keystore.properties` überstimmt vollständige Umgebungsvariablen lautlos** – `android/app/build.gradle.kts:11-28`
   Problem: `releaseSigning` nimmt `keystore.properties`, sobald die Datei existiert, und `orElse(env)` greift nur bei fehlender Datei. `completeOrNull` prüft erst danach die vier Werte.
   Szenario: Eine Vorlage, die mit `CHANGE_ME` oder nur teilweise ausgefüllt ist, liegt in `android/`. In CI sind `DIMULI_*` vollständig gesetzt. `requireReleaseSigning` bricht mit „nicht konfiguriert“ ab, obwohl die Variablen stimmen. Die Meldung nennt beide Quellen, aber nicht, dass die Datei gewonnen hat. Es gibt keinen Geheimnis-Leak, nur eine Fehlbedienung.
   Vorschlag: Beide Quellen getrennt auswerten und die erste vollständige nehmen, etwa `fileData?.let(::completeOrNull) ?: envData?.let(::completeOrNull)`. Alternativ in der Fehlermeldung ergänzen, dass eine vorhandene Datei Vorrang hat.

#### 🟡 Hinweise

1. **`selection_images` überspringt fehlende Bilder, `remove_image` indexiert aber nach Zellen** – `crates/dimuli-app/src/view.rs` (`selection_images`) und `state.rs:876`
   `filter_map` lässt Bilder aus, die nicht im Store sind. Das Overview-Modell wäre dann kürzer als `collage.cells()`, und `remove(index)` träfe das falsche Bild. Der Store enthält per Konstruktion alle Bilder der Collage, daher heute nicht auslösbar (Vermutung). Robuster wäre, `remove_image` über dieselbe gefilterte Liste zu indizieren oder die Invariante per `debug_assert!` zu sichern.
2. **Sofortiges Entfernen ohne Rückfrage** – `ui/selection-grid.slint:45-52`
   Ein Tipp auf das 48-px-Feld in der Kachelecke entfernt das Bild sofort und löscht die Cache-Kopie. Das ist D-konform und erreicht die Touch-Ziel-Mindestgröße. Das Feld deckt aber ein Viertel einer 96-px-Kachel ab. Danach ist ein erneutes Auswählen nötig. Nur zur Abwägung.
3. **`buildRust`-Eingaben** – `android/app/build.gradle.kts:84-93`
   Abgedeckt sind `Cargo.toml`, `Cargo.lock`, `clippy.toml`, `crates/**` (inkl. `build.rs`, `ui/*.slint`, `licenses/*.txt` als `include_str!`), ABIs und `ANDROID_NDK_HOME`. Es gibt keine `include_*!`-Pfade außerhalb von `crates/`. Nicht erfasst sind die Rust-Toolchain-Version, die cargo-ndk-Version und eine künftige `.cargo/config.toml` oder `rust-toolchain.toml`. Nach einem `rustup update` bleibt ein UP-TO-DATE-Build mit altem `.so`. Optional `inputs.property("rustc", …)` oder diese Dateien in den `include` aufnehmen. Außerdem durchläuft `fileTree(rootDir.parentFile)` das ganze Repo (`.git`, `.planning`, `android/build`). Es ist nur durch `include` gefiltert, `exclude("**/target/**")` prunt nur `target`. Eine Beschränkung auf `crates/` und die vier Dateien einzeln wäre schneller.
4. **`storeFile` wird nicht auf Existenz geprüft** – `build.gradle.kts` (`completeOrNull`)
   Ein falscher Pfad scheitert erst später in AGP, nicht früh in `requireReleaseSigning`. Optional ergänzen. Die Meldung darf den Pfad nennen, aber nie Passwörter.
5. **Passwörter im Configuration-Cache-Eintrag** – `build.gradle.kts` (`signingData` wird zur Konfigurationszeit gelesen)
   Gradle verschlüsselt Configuration-Cache-Einträge, es werden keine Werte geloggt oder gedruckt, und es ist kein Geheimnis getrackt (`.gitignore` hat `/android/keystore.properties`, `*.jks`, `*.keystore`; `git ls-files` findet keine Keystores). Der Hinweis ist nur, dass die Passwörter im Cache-Eintrag liegen. Das ist für ein lokales Projekt vertretbar.
6. **`forget_images` legt bis zu `MAX_IMAGES + 2` = 38 lokale Referenzen in einem Frame an, der für 16 deklariert ist** – `crates/dimuli-app/src/platform/android.rs:225` (`with_local_frame(16, …)`)
   ART erzwingt die Kapazität nicht hart (Tabellenlimit 512), daher funktioniert es. Streng nach JNI-Spezifikation wäre die Kapazität zu klein. Die Schleifen-Strings würden bei jni 0.22 vermutlich beim Drop frei, was ich nicht verifiziert habe. Entweder die Frame-Größe in `with_activity` anheben (z. B. 64) oder `forget_images` in Blöcke teilen.
7. **Veralteter Filter-Job nach Verkleinern der Vorschau** – `state.rs:1622` (`finish_filter`) und `images.rs:323` (`replace_preview`)
   Vermutung, unwahrscheinlich: Ein vor dem Verlassen des Editors gestarteter Filter-Job liefert nach Hinzufügen und Neu-Decodieren sein Ergebnis mit derselben `seq`. `set_filtered` installiert dann ein Filterbild in der alten, größeren Auflösung für ein Bild mit verkleinerter Vorschau. Das Budget wird um höchstens ein Bild kurz überschritten. Optional beim Ersetzen die Auflösung prüfen oder `filter_seq` erhöhen.
8. **Stille Deduplizierung** – `MainActivity.kt` (`copyToCache`, `selection.containsKey`) und `state.rs:566`
   Wählt der Nutzer nur bereits vorhandene Bilder erneut, wertet Rust das wie „abgebrochen“. Es gibt keine Rückmeldung, und doppelt gewählte Bilder belegen im Picker Plätze. Funktional korrekt. Eine Meldung wie „Bild ist schon in der Auswahl“ wäre nur UX.
9. **Fehlender Bild-Cache-Aufräumpfad bei hartem Prozess-Tod** – `MainActivity.kt:53-57`
   Kein Befund. `onCreate` räumt `picked/` weiterhin per `deleteRecursively` auf, auch bei Prozess-Tod. Die Auswahl-Map und `nextImage` leben im Activity-Objekt, und nach Neustart der Activity fängt die Nummerierung bei 0 an. Das ist konsistent, weil vorher gelöscht wird.
10. **Testmodul-Aufbau (nicht aus Phase 10)** – `state.rs:1881-1899`
    Die beiden Restart-Notice-Tests stehen vor `use super::*;` und nutzen vollqualifizierte `super::…`-Pfade. Das gilt gleich im Baseline-Stand (`f1e5051`, Zeile 1520/1530) und verletzt nichts. Optional unter die Imports ziehen. Die Tests prüfen Verhalten (persistenter Fehler auf Start, Timer versteckt die Meldung nicht) und sind aussagekräftig.
11. **Docs** – `CLAUDE.md` nennt die Struktur und Befehle weiterhin korrekt. `docs/PLAN.md`, `ARCHITECTURE.md` und `STORE_PLAN.md` sind angepasst. In `CLAUDE.md` fehlen die neuen Release-Befehle (`assembleRelease` mit Signierdaten, `smoke.sh -u`). Optional.

### Nachweise zu den Prüfpunkten

**Release**
- Nichts Geheimes getrackt: `android/keystore.properties` ist git-ignoriert, nur `keystore.properties.example` mit `CHANGE_ME` ist neu. `git ls-files` enthält keine `.jks`/`.keystore`. Meldung und Logs nennen nur Schlüsselnamen und Variablen, keine Werte.
- `requireReleaseSigning` hängt an `preReleaseBuild`, und `buildRust.mustRunAfter(requireReleaseSigning)` stellt die Reihenfolge sicher. `completeOrNull` verlangt genau vier nichtleere Werte.
- Keep-Regel: Es werden nur `public <methods>` und `private native <methods>` von `MainActivity` gehalten. `configuration.txt` des Release-Builds zeigt die Regel aus `keepRules/jni-bridge.keep` (automatisch von AGP 9 übernommen). `seeds.txt` enthält u. a. `forgetPicked`, `pickImages`, `nativeSaved`. Alle von Rust per Name gerufenen Methoden (`collageLostOnRestart`, `installBackCallback`, `setCollageOpen`, `pickImages`, `saveToGallery`, `share`, `shareSaved`, `forgetPicked`) sind `public`.
- `isDebuggable = false` gesetzt und `optimization { enable = true }` aktiv.
- Configuration-Cache-sichere Provider: `providers.fileContents`, `environmentVariable`; `requireReleaseSigning` erfasst nur das Boolean `present`.

**ANDR-09** (`platform/android.rs`)
- Jeder Startfehler (Slint-Init, `register_natives`, `run`) ruft `close_app()` und kehrt zurück. Es wird kein JNI-Aufruf mit schwebender Java-Exception abgesetzt: `with_activity` nutzt `attach_current_thread`, das Ausnahmen beim Verlassen abfängt, und `with_local_frame`.
- Alle `unsafe`-Stellen haben `// SAFETY:` (`no_mangle`, `as_cast_raw`, `register_native_methods`).

**forgetPicked**
- Kanonischer Elternpfad `cacheDir/picked` und Name `img-\d+` werden vor jedem Löschen geprüft (`MainActivity.kt:113-135`). Symlinks lösen sich auf und werden übersprungen.
- Läuft auf dem `io`-Executor, fängt `IOException`, `SecurityException` und `Exception` und wirft nie zum Aufrufer (`RejectedExecutionException` wird geloggt). Ist `public` und im Keep-Set. JNI-Signatur `([Ljava/lang/String;)V` steht auf Kotlin- und Rust-Seite.
- `selection` und `nextImage` werden nur auf `io` angefasst, Namen werden nie wiederverwendet.

**Discard-Outbox** (`state.rs`)
- Verworfen werden: Kürzung (`begin_loading`), fehlgeschlagene und unlesbare Ergebnisse (`ingest`), abgelehnte Ladung, späte Ergebnisse (`finish_loading`), Loader-Startfehler (`loading_failed`), `remove_image`, `discard_collage` (Neue Collage und letztes Bild), fehlgeschlagener Aufbau (Append-Fehler, Err-Zweig mit Dedupe über `contains`).
- Nie verworfen werden behaltene, doppelte (`retain`/`pick_cancelled`) und Reload-Pfade. Abgesichert durch die `discard_*`-Tests.
- Der Controller leert die Outbox in `refresh()` mit eigenem kurzen Borrow und ruft die Plattform ohne gehaltenen State-Borrow.

**with_images / rebuild**
- Format, Stil und Anpassungen bleiben (Setzen vor dem Übernehmen der Framings). Das Framing behaltener Bilder wird per `set_transform` geklemmt. Die Vorlage wird nach Namen neu gewählt, sonst die erste. Der Filterzustand bleibt unberührt.
- Vorschauen werden mit ihrer Quelle verworfen (`ImageStore::remove`, `preset_thumbs`). `replace_preview` setzt gefilterte Kopien zurück. `ImageId`s werden nie wiederverwendet, daher kein Verwechseln verspäteter Thumbnail-Jobs.

**Zustandsmaschine**
- Zurück im Editor verwirft nie (`request_back`). Das Lifecycle-Flag kommt aus `collage_open()`. `begin_picking` und `remaining_slots` sind abgesichert, und die Vorschau-Budget-Invariante hat einen Test (36-Bilder-Folgen).
- `show_restart_notice` ist ein persistenter Fehler, den der Success-Timer nicht versteckt.

**FILT-07 und Slint**
- `after_manual_filter_change` läuft nur bei echter manueller Slider-Änderung (Preset- und Intensitätspfade bleiben unberührt).
- Dialog-Stapelung: keine Bindungsschleife (`stacked` hängt nur an `preferred-width` und `self.width`), Dialoge schließen per Zurück in der richtigen Reihenfolge.
- Slint-Regeln: eine Komponente pro Datei, Theme-Tokens (`selection-thumb`, `remove-badge`), Texte per `@tr`, Touch-Ziele ≥ 48 px (`Theme.touch-target`).

**Rust-Hygiene**
- Alle `unwrap`, `expect` und Indizierungen liegen in `#[cfg(test)]`. Es gibt kein `panic!` im Produktionscode.
- Neue Tests nutzen höchstens 64 px mit generierten Daten (größte Pixelwerte in `previews_over_budget` sind reine Zahlen ohne Puffer). Es wurde keine Abhängigkeit hinzugefügt (`Cargo.toml` und `Cargo.lock` unverändert).

### Positiv
- Die Discard-Outbox ist konsequent als Zustandsübergang modelliert und gut getestet. Die `LoadRequest` trägt Pfade, Kürzung, Budget und Reload gemeinsam, sodass kein Pfad unbeantwortet bleibt.
- `forgetPicked` validiert doppelt (Rust und Kotlin) und ist gegen Pfadmanipulation gehärtet (kanonisch, festes Namensmuster).
- `Collage::with_images` ist rein im Core, dokumentiert (Fehlerfälle, Einheiten) und hat eigene Tests.
- Die Signierung scheitert früh und ohne Werte in der Meldung. Die Keep-Regel ist minimal und im Build-Ergebnis verifiziert.

### Fazit
Die Änderung ist sauber umgesetzt (fmt, clippy, Android-clippy, 479 Tests grün) und erfüllt die geprüften Anforderungen. Vor dem Commit sollte `confirm_new_collage` einen Zustands-Guard bekommen (Wichtig 1). Die Signierdaten-Quellen sollten getrennt ausgewertet werden (Wichtig 2). Die Hinweise sind optional.
