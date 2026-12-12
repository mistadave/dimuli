## Review: Phase 9 – Filter und Anpassungen (Meilenstein 12), `git diff e674295 -- crates android` (e118856) plus uncommitted `crates/dimuli-app/ui/value-slider.slint`

**Ergebnis:** ⚠️ freigegeben mit Auflagen. Es gibt keinen kritischen Befund, aber drei wichtige (Warning).

### Automatische Prüfungen
| Prüfung | Ergebnis |
|---|---|
| fmt | ✅ sauber |
| clippy (`--workspace --all-targets -D warnings`) | ✅ keine Warnungen |
| test | ✅ collage-core 144, dimuli-app 251 bestanden, 0 fehlgeschlagen |
| Android-clippy (cargo ndk) | nicht ausgeführt: `android/` und `platform/` sind unverändert (Diff leer) |
| cargo audit | nicht installiert; keine neue Abhängigkeit, `Cargo.toml` unverändert |

### Befunde

#### 🔴 Kritisch
keine

#### 🟠 Wichtig (Warning)
1. **Doppeltipp-Erkennung verändert Verhalten der Slider in Stil-Panel und Einstellungen** – `crates/dimuli-app/ui/value-slider.slint:68-79` und `:88-92`
   - Problem: Die Erkennung sitzt jetzt im gemeinsamen `ValueSlider` und läuft für jeden Slider. `reset` ist aber nur bei den Filter-Slidern angeschlossen. Das ist nur in `ui/filter-panel.slint` der Fall. Bei Abstand, Rand und Eckenradius (`settings-panel.slint:28-50`) und beim JPEG-Qualitäts-Slider (`settings-screen.slint:143`) gibt es keinen Handler.
   - Szenario: Der Benutzer tippt auf den Abstand-Slider und setzt innerhalb von 500 ms und 10 px erneut auf, um weiterzuziehen. Dieses zweite Aufsetzen ruft `reset()` auf und läuft ins Leere. `emit-value` wird nicht aufgerufen, und `gesture-reset` unterdrückt auch `moved`. Der Slider reagiert dann für diese ganze Geste nicht. Das widerspricht der Vorgabe, dass Einstellungsbildschirm und Stil-Panel sich nicht ändern.
   - Vorschlag: Eine Property `in property <bool> reset-on-double-tap: false;` einführen und im Block mit `root.reset-on-double-tap &&` einleiten. In `SliderRow` durchreichen und nur im `FilterPanel` auf `true` setzen.
2. **Das Filtern verhungert bei laufendem Ziehen: nur das erste Bild wird live aktualisiert** – `crates/dimuli-app/src/images.rs:326-335` (`next_to_filter`), `crates/dimuli-app/src/state.rs` `begin_filter`
   - Problem: Gewählt wird das erste Bild in Zellreihenfolge, dessen `filtered_seq != current seq`. Ändert sich `filter_seq` während eines Jobs, ist Bild 0 beim nächsten Aufruf wieder das erste. Der Test `filter_job_one_in_flight_and_newest_values_win` (`state.rs`, `again.image == ids[0]`) hält genau dieses Verhalten fest.
   - Szenario: Bei 9 oder 36 Bildern ziehen Benutzer einen Slider. Jeder Job dauert länger als das Intervall der Slider-Events. Dann filtert jeder Job wieder Bild 0 mit dem neuesten Wert, und Bild 1 bis n bleiben unverändert oder zeigen den alten Wert, bis die Geste pausiert. Das ist D-14 formal erfüllt, die Live-Vorschau zeigt aber nur eine Zelle.
   - Vorschlag: Das Bild mit dem kleinsten `filtered_seq` wählen. `None` kommt zuerst, bei Gleichstand gilt die Zellreihenfolge. Dann wird reihum gefiltert. Test anpassen.
3. **Touch-Ziele unter 48 px: Vorher-Button und Stil/Filter-Umschalter** – `crates/dimuli-app/ui/theme.slint` (`compact-button-height: 36px`), `compare-button.slint:10-11`, `editor-screen.slint:29-35` und `:79-85`, `choice-row.slint:10-18`
   - Problem: Guidelines 4 / Slint verlangt Touch-Ziele von mindestens 48 px. Beide Elemente sind 36 px hoch. Der Kommentar nennt „owner request“, aber die Guidelines sind nicht angepasst.
   - Vorschlag: Entweder die Ausnahme in `docs/CODING_GUIDELINES.md` festhalten, oder die Touch-Fläche auf 48 px vergrößern und nur die sichtbare Fläche 36 px hoch zeichnen. Beim Vorher-Button, den man gedrückt hält, ist das besonders relevant.

#### 🟡 Hinweis
1. **Doppeltipp-Logik (neu in `value-slider.slint`, Bewertung):**
   - `animation-tick()` ist für die Logik ausreichend. Der Wert wird bei jedem Event-Loop-Durchlauf aktualisiert und ist zum Zeitpunkt eines Touch-Events frisch. Ein veralteter Wert würde Doppeltipps höchstens knapper erkennen, nie fälschlich. Auf der Emulatorprüfung beruht das Urteil, Plattformen ohne diese Annahme habe ich nicht geprüft.
   - Der Gesten-Reset (`gesture-reset`) ist korrekt. Er wird bei `down` gesetzt oder gelöscht und bei `up` und `cancel` zurückgesetzt. Ein dritter Tap beginnt neu, weil `has-last-down` zurückgesetzt wird.
   - Die Zeit wird ab dem vorherigen `down` gemessen, nicht ab dem `up`. Ein langer Drag (≥ 500 ms) gefolgt von einem Tap zählt nie als Doppeltipp. Das ist akzeptabel.
   - Die Magic Numbers `500ms` und `10px` gehören nach `Theme`.
2. **`Custom` auch bei unverändertem Wert:** `state.rs` `set_filter_slider` und `reset_filter_slider`. `set_adjustments` liefert `true`, wenn sich nichts geändert hat, daher wird `filter_choice` auf `Custom` gesetzt. Beispiel: Bei „Original“ und neutralem Slider wechselt ein Doppeltipp (Reset) die Auswahl auf „Benutzerdefiniert“ und blendet die Stärke aus, obwohl alle Werte neutral sind. Vorschlag: Nur auf `Custom` wechseln, wenn sich die Werte wirklich geändert haben.
3. **Speicher:** Mit aktivem Filter hält jedes Bild die ungefilterte und die gefilterte Vorschau. Das ist der Plan (D-13, nur bei aktivem Filter), verdoppelt aber das Vorschaubudget. Hinzu kommt pro Job ein Luma- und ein Blur-Plane (je 2 B/px). Bei 9 Bildern mit 2048 px sind das etwa 300 MB nur für Previews. Auf Geräten mit wenig RAM prüfen und in `docs/ARCHITECTURE.md` festhalten.
4. **`docs/ARCHITECTURE.md`** erwähnt das Filter-Modul, die zwei Worker-Threads und den Datenfluss kaum (ein einziger Treffer für „filter“). `docs/PLAN.md` hat nur eine Zeile für M12, der Haken fehlt noch.
5. **Kleinigkeiten:**
   - `texts.slint`: Der Kommentar „Same order as `FilterSlider::ALL`“ steht über `preset-names` statt über `filter-slider-labels`.
   - `compare-button.slint:9`: `min-width: 64px` ist eine Magic Number und gehört in `Theme`.
   - `images.rs` `preset_thumbnails`: Die Schleife `*dst = src` kann durch `copy_from_slice` ersetzt werden.
   - `begin_filter` alloziert bei jedem `update()` ein `order`-Vec, sobald ein Filter aktiv ist. Das ist harmlos, weil Gesten-Moves es nicht berühren.

### Geprüfte Punkte aus dem Auftrag (bestanden)
- **Eine Pixelfunktion (D-05, D-02):** `render::compose`, `images::filter_preview` und `images::preset_thumbnails` rufen alle `apply_adjustments` auf. Es gibt keinen presetspezifischen Pixelcode, ein Preset ist nur `Adjustments`. Der Hintergrund wird nie gefiltert, denn der Filter läuft pro Zelle vor `blit_rounded`. Der Test `export_filter_applies_to_cells_and_keeps_the_background` prüft das exakt. Neutral ergibt `luts == None` und damit Bit-Identität, der Test `export_with_neutral_adjustments_skips_the_filter` bestätigt es.
- **D-09:** Die Sigma ist immer `DETAIL_SIGMA_REL × detail_px`. Die Vorschau übergibt `min(w,h)`, der Export `detail_px_for_crop`, die Thumbnails `edge`. Nicht-endliche oder zu kleine Sigmas (< 0.8 px) überspringen die Klarheit. `box_radii` begrenzt auf 1e5, und die Radien werden auf `max(w,h)` geklemmt. Es gibt kein `image`-Blur mit Assert-Panics.
- **Pixelschleifen:** Die Schleifen nutzen `as_chunks_mut` und `get`, keine Indizes. Laufende Summen und Größen sind `u64` oder `checked_mul`. Alpha bleibt unberührt, und `box_line` ist auch für `r > n` korrekt. CoW: `filter_preview` klont den `SharedPixelBuffer` und schreibt per `make_mut_bytes`, der Store bleibt unverändert (Test vorhanden).
- **D-14:** Es läuft höchstens ein Filter-Job und ein Thumbnail-Job (`filter_in_flight`, `thumbnails_in_flight`). Veraltete Ergebnisse werden verworfen (`seq > neutral_seq`, nicht neutral, unbekannte Bild-ID, `set_filtered` mit `seq <=`). Fehler werden gespeichert und nicht wiederholt. Beide Worker nutzen `catch_unwind`. Der State-Borrow endet vor dem `spawn` und vor `post`. `update_gesture` startet keine Jobs, und kein Pixelcode läuft im UI-Thread.
- **D-13, D-10, D-11, D-03, D-15:** Der Vergleich wird bei Export, Zurück (`request_back` und `confirm_back`), neuer Collage und Filteränderung beendet. Manuelle Änderungen setzen `Custom`. Die Stärke gilt nur für Presets außer „Original“, ignoriert NaN, rundet und klemmt. Reset-Punkte liegen in `finish_loading` und `confirm_back`. Nichts wird persistiert.
- **Slint:** Eine Komponente pro Datei, Texte nur in `texts.slint` mit `@tr`, Größen aus `Theme`. Ausnahmen sind die Touch-Ziele (siehe Befund 3) und die Magic Numbers (Hinweis 1 und 5).
- **Tests:** Alle neuen Tests nutzen generierte Bilder mit höchstens 64 px. Im Produktionscode gibt es kein `unwrap`, `expect`, `panic!` oder ungeprüftes Indexing. Doku mit Einheiten ist an den neuen `pub`-Items in collage-core vorhanden. Es gibt keine neue Abhängigkeit, Kotlin und `platform/` sind unverändert.

### Positiv
- Die Trennung ist sauber: reine Slider-Werte im Core, Presets als Daten, eine LUT-Pipeline mit u16-Zwischenwerten.
- Die Tests sind stark: Vorschau gegen Export (Toleranz begründet), Reihenfolge von Sequenzen, Neutral-Bit-Identität und Klarheit bei Zoom-Crop.
- Die Fehlerpfade sind robust: Spawn-Fehler und Panics lassen das In-Flight-Flag immer enden.

### Fazit
Technisch solide und gut getestet, keine Blocker. Vor dem Abschluss sollten die Befunde 1 (Doppeltipp nur für Filter-Slider), 2 (Round-Robin statt „erstes Bild zuerst“) und 3 (Touch-Ziel oder Guideline-Ausnahme) behoben werden. Danach `docs/ARCHITECTURE.md` und den Haken in `docs/PLAN.md` nachziehen.
