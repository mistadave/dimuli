# Bild-Erkennungsvergleich

Das eigenständige Cargo-Projekt vergleicht lokale Erkennungsmodelle. Es ändert die Abhängigkeiten der App nicht. Verglichen werden die Gesichtserkennung YuNet und die Szenenmodelle MobileNetV4-small und TinyCLIP; Herkunft und Lizenzen stehen in `LICENCES.md`. Die gemeinfreien Beispielbilder stammen aus NASA und Wikimedia Commons, die Quellen und Prüfsummen stehen in `sample-images.tsv`.

## Modelle bauen

```sh
tools/recognition-bench/scripts/build-models.sh
```

Das Skript braucht `python3.11`, legt `.venv` an, lädt die Gewichte (`fetch-models.sh`), exportiert die Szenenmodelle nach `models/` und prüft alle Prüfsummen. Bis eine korrigierte Pillow-Version veröffentlicht ist, wird der Quellstand mit der Korrektur für CVE-2026-137940 gebaut. Dafür werden zusätzlich ein C/C++-Compiler sowie die Entwicklungsdateien für Python, libjpeg und zlib benötigt (unter Debian/Ubuntu: `build-essential python3.11-dev libjpeg-dev zlib1g-dev`). Die Referenzwerte in `reference/` stammen aus ONNX Runtime und werden nur nach einer Änderung an Modellen oder Vorverarbeitung neu erzeugt:

```sh
cd tools/recognition-bench && .venv/bin/python -I python/reference.py
```

`cargo test` vergleicht das Programm damit (Toleranz 0,01) und schlägt ohne die Modelle fehl.

## Szenen-Varianten

| Variante | Inhalt |
|---|---|
| A | Kaskade: MobileNetV4-small für alle Fotos, TinyCLIP nur für Kandidaten ab der Vorfilterschwelle; abgelehnte Fotos erhalten den Naturwert 0 |
| B | nur MobileNetV4-small |
| C | nur TinyCLIP |

```sh
cargo run --release --manifest-path tools/recognition-bench/Cargo.toml -- scene \
  --image /pfad/zum/foto.jpg --models tools/recognition-bench/models --variant A
cargo run --release --manifest-path tools/recognition-bench/Cargo.toml -- sizes \
  --models tools/recognition-bench/models
```

`scene` druckt den Naturwert und bei A den Vorfilterwert (mit der vorläufigen Vorfilterschwelle 0,02). Mit `--motifs` folgt bei A und C eine Zeile mit den acht unkalibrierten Motivwerten (B kennt keine Motive). `sizes` zeigt je Modelldatei Grösse und gzip-Grösse.

Nach einer Änderung an `python/prompts.json` lassen sich nur die Textdateien ohne Netzzugriff neu erzeugen (danach `models.sha256`, `manifest.tsv` und die Referenzwerte nachführen):

```sh
cd tools/recognition-bench && .venv/bin/python -I python/export_tinyclip.py --text-only \
  --weights models/source/tinyclip/model.safetensors --tokenizer models/source/tinyclip/tokenizer.json \
  --prompts python/prompts.json --out-dir ../../crates/dimuli-app/models --copy-to models
```

## So bereitest du den Fotoordner vor

Lege den eigenen Fotoordner ausserhalb des Repositories an und sortiere die Fotos in `group`, `selfie`, `landscape` (Natur) und `other`. Verwende die Originaldateien direkt vom Telefon per USB, da Messenger und Cloud-Vorschauen EXIF-Daten zur Frontkamera entfernen können. Richtwert sind mindestens 50 Fotos je Ordner. Nimm unter `other` auch Stadtansichten, Tiere, Essen und Gegenstände auf, unter `landscape` auch Hochformate und Wanderer als kleine Person vor einem Panorama. Nur JPEG- und PNG-Bilder werden dekodiert. Gruppen-Selfies dürfen im Selfie-Ordner liegen und zählen doppelt. Der Bericht weist solche Überschneidungen aus. Bei leerer Klasse sind die Quoten nicht verfügbar.

```sh
tools/recognition-bench/scripts/fetch-models.sh --sample
cargo run --release --manifest-path tools/recognition-bench/Cargo.toml -- faces \
  --dataset tools/recognition-bench/sample --models tools/recognition-bench/models --input 320
cargo run --release --manifest-path tools/recognition-bench/Cargo.toml -- report \
  --dataset /pfad/zum/fotoordner --models tools/recognition-bench/models \
  --out tools/recognition-bench/results/vergleich
```

`faces` zeigt je Ordner nur Anzahlen. `report.md` enthält die Schwellenreihen und Präzision sowie Trefferquote getrennt nach Auswahl- und Prüfhälfte. Die Auswahl bevorzugt mindestens 90 % Präzision und die höchste Trefferquote. Die Prüfhälfte wird für diese Auswahl nicht verwendet. Fotos ohne LensModel werden separat gezählt.

Für Landschaften wertet der Bericht die Varianten A, B und C aus: Natur laut Szene und grösstes Gesicht unter `landscape_max_face_area`. Bei A wird zuerst der höchste Vorfilter gewählt, der höchstens 2 % der Naturfotos der Auswahlhälfte verliert. Er nennt den Anteil der Fotos, die bei A das grosse Modell brauchen, und speichert ihn für `time` in `results/candidate-share.txt`. Wo die Mindestwerte nicht erreichbar sind, steht das im Bericht; die Reihen nutzen dann einen als solchen bezeichneten Bezugspunkt.

Die Option `--details` erzeugt zusätzlich eine lokale CSV-Datei mit relativen Dateinamen. Sie ist nur für den Besitzer bestimmt und ausschliesslich im ignorierten Ordner `results/` oder ausserhalb des Repositories zulässig. Fotos und Einzelresultate niemals hochladen oder einchecken. Die Auswertung selbst braucht keinen Internetzugriff.

## Alle Messungen in einem Lauf

```sh
tools/recognition-bench/scripts/measure-all.sh --dataset /pfad/zum/fotoordner --name vergleich
# Generalprobe mit den freien Bildern
tools/recognition-bench/scripts/measure-all.sh --dataset tools/recognition-bench/sample --seconds 5 --name rehearsal
# Optional: mit angeschlossenem OnePlus, Android-USB-Debugging bestätigt
tools/recognition-bench/scripts/measure-all.sh --dataset /pfad/zum/fotoordner --serial SERIAL --name telefon
```

Wähle pro Durchlauf einen neuen Ergebnisnamen. Das Skript prüft den Fotoordner, schreibt den Summenbericht, die Modellgrössen sowie die Zeitmessungen für A, B und C mit 320, 416 und 512 px und je 1 und 4 Threads nach `results/<name>/`. Mit `--serial` misst es dieselben Einstellungen auf dem Telefon, mit einer Minute Pause zwischen den Messungen. Fotos bleiben im ursprünglichen Ordner; auf das Telefon gelangen ausschliesslich die Binärdatei und die Modelle. Der künstliche Beispieldatensatz ist die einzige erlaubte Ausnahme vom Fotoordner ausserhalb des Repositories.

## Zeitmessung

```sh
cargo run --release --manifest-path tools/recognition-bench/Cargo.toml -- time \
  --models tools/recognition-bench/models --input 320 --threads 1,4 --seconds 60
cargo run --release --manifest-path tools/recognition-bench/Cargo.toml -- time \
  --models tools/recognition-bench/models --input 320 --threads 4 --seconds 60 \
  --variant A --candidate-share 0.3
tools/recognition-bench/scripts/run-on-device.sh -s SERIAL -a arm64-v8a
```

Ohne `--variant` wird nur YuNet gemessen, mit `--variant` YuNet samt Szene. `--candidate-share` gilt nur für A; ohne die Option zählt der Anteil aus dem letzten Bericht, sonst 0,3. Die Ausgabe nennt den verwendeten Wert. Das Geräteskript misst bisher nur YuNet.

Die Zeitmessung nutzt deterministische, im Speicher erzeugte Bilder. Sie misst Vorverarbeitung, Inferenz und Dekodierung. `per_image_worker_ms` ist die mittlere Zeit pro Foto und Thread, `throughput_ms` die Wandzeit pro abgeschlossenem Foto über alle Threads. `first10s_ms` und `last10s_ms` vergleichen die ersten und letzten zehn Sekunden für eine mögliche Drosselung, `for3000_s` rechnet den Durchsatz auf 3000 Fotos hoch. Host- und Emulatorzeiten sind kein Massstab für das Telefon. Das Geräteskript benötigt eine ausdrückliche Seriennummer, kopiert nur die benötigten Modelle und die Binärdatei in ein temporäres Verzeichnis und räumt danach wieder auf.
