# Bild-Erkennungsvergleich

Das eigenständige Cargo-Projekt vergleicht lokale Erkennungsmodelle. Es ändert die Abhängigkeiten der App nicht. YuNet stammt aus OpenCV Zoo (MIT). Die gemeinfreien Beispielbilder stammen aus NASA und Wikimedia Commons, die Quellen und Prüfsummen stehen in `sample-images.tsv`.

## Fotoordner

Lege den eigenen Fotoordner ausserhalb des Repositories an und sortiere die Fotos in `group`, `selfie`, `landscape` (Natur) und `other`. Nur JPEG- und PNG-Bilder werden dekodiert. Gruppen-Selfies dürfen im Selfie-Ordner liegen und zählen doppelt. Der Bericht weist solche Überschneidungen aus. Bei leerer Klasse sind die Quoten nicht verfügbar.

```sh
tools/recognition-bench/scripts/fetch-models.sh --sample
cargo run --release --manifest-path tools/recognition-bench/Cargo.toml -- faces \
  --dataset tools/recognition-bench/sample --models tools/recognition-bench/models --input 320
cargo run --release --manifest-path tools/recognition-bench/Cargo.toml -- report \
  --dataset /pfad/zum/fotoordner --models tools/recognition-bench/models \
  --out tools/recognition-bench/results/vergleich
```

`faces` zeigt je Ordner nur Anzahlen. `report.md` enthält die Schwellenreihen und Präzision sowie Trefferquote getrennt nach Auswahl- und Prüfhälfte. Die Auswahl bevorzugt mindestens 90 % Präzision und die höchste Trefferquote. Die Prüfhälfte wird für diese Auswahl nicht verwendet. Fotos ohne LensModel werden separat gezählt.

Die Option `--details` erzeugt zusätzlich eine lokale CSV-Datei mit relativen Dateinamen. Sie ist nur für den Besitzer bestimmt und ausschliesslich im ignorierten Ordner `results/` oder ausserhalb des Repositories zulässig. Fotos und Einzelresultate niemals hochladen oder einchecken. Die Auswertung selbst braucht keinen Internetzugriff.
