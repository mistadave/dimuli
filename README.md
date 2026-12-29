# dimuli

Collage-Maker für Android (Rust + Slint). Plan und Fortschritt: [`docs/PLAN.md`](docs/PLAN.md),
Architektur: [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md).

## Debugging auf einem echten Android-Gerät (WSL2)

Die Entwicklung läuft komplett in WSL2. Ein per USB angeschlossenes Gerät sieht WSL nicht automatisch:
Es wird mit [usbipd-win](https://github.com/dorssel/usbipd-win) von Windows an WSL weitergereicht.
`adb` läuft nur in WSL, unter Windows wird es nicht gebraucht.

### Einmalig: Gerät vorbereiten

1. Auf dem Gerät: Einstellungen → Über das Telefon → 7× auf **Build-Nummer** tippen.
2. Entwickleroptionen → **USB-Debugging** einschalten.
3. Per USB anschließen (möglichst direkt am Laptop, Datenkabel). USB-Modus „Dateiübertragung“ wählen.

Windows muss das Gerät mit ADB-Schnittstelle erkennen. In WSL:

```sh
usbipd.exe list
# 1-1    18d1:4ee9  MIDI function, ADB Interface    Not shared
```

Steht dort nur „MIDI function“, ist USB-Debugging aus. Steht dort „Unbekanntes USB-Gerät“
(`0000:0002`), Kabel neu einstecken oder das Gerät neu starten.

### Einmalig: Gerät für WSL freigeben (Windows, Admin)

In einer **Admin-PowerShell** (BUSID aus `usbipd list`):

```powershell
usbipd bind --busid 1-1
```

Die Freigabe bleibt über Neustarts bestehen.

### Einmalig: udev-Regel in WSL

Ohne Regel meldet `adb devices` `no permissions`. Regel für die Hersteller-ID des Geräts anlegen
(VID aus `usbipd.exe list`, z. B. `18d1` für Google/OnePlus):

```sh
echo 'SUBSYSTEM=="usb", ATTR{idVendor}=="18d1", MODE="0666", GROUP="plugdev"' \
  | sudo tee /etc/udev/rules.d/51-android.rules
sudo udevadm control --reload-rules && sudo udevadm trigger
```

Der Benutzer muss in der Gruppe `plugdev` sein (`id`). War das Gerät beim Anlegen der Regel schon
angehängt, einmal trennen und neu anhängen (siehe unten), damit die Regel greift.

### Jedes Mal: Gerät an WSL anhängen

Nach jedem Ein-/Ausstecken und nach jedem Neustart von Windows oder WSL:

```sh
usbipd.exe list                          # BUSID prüfen, kann sich ändern
usbipd.exe attach --wsl --busid 1-1
adb devices -l
# 8200fcc9    device usb:1-1 product:... model:...
```

Beim ersten Verbinden auf dem Gerät „USB-Debugging zulassen?“ bestätigen
(„Immer von diesem Computer zulassen“), sonst steht es als `unauthorized` in der Liste.

Probleme:

- `no permissions`: udev-Regel fehlt oder greift noch nicht → `usbipd.exe detach --busid 1-1`,
  dann erneut `attach`.
- `Device in error state` beim Attach: ein paar Sekunden warten und `attach` wiederholen.
- `adb` hängt: `adb kill-server`, dann `adb devices`.
- Attach meldet keinen Fehler, aber `adb devices` bleibt leer (`dmesg`: `vhci_hcd: connection closed`):
  Gerät entsperren, Kabel neu einstecken, erneut `attach`.
- OnePlus/OxygenOS: `adb shell settings put …` (z. B. Drehung) scheitert mit `WRITE_SETTINGS`-Fehler,
  bis in den Entwickleroptionen **„Berechtigungsüberwachung deaktivieren“** eingeschaltet ist.
  Alternative ohne diese Option: `adb shell cmd window user-rotation lock 1` bzw. `free`.

### Bauen, installieren, prüfen

```sh
android/gradlew -p android assembleDebug   # Debug-APK, beide ABIs
android/scripts/check-apk.sh               # 16-KB-Ausrichtung, Berechtigungen, SDK-Versionen
android/scripts/smoke.sh -s <SERIAL>       # installieren, starten, Start-Log prüfen, Zurück schließt die App
adb -s <SERIAL> logcat -s dimuli           # App-Logs
```

Ohne `-s` nimmt `smoke.sh` das erste verbundene Gerät. Sind Emulator und Gerät gleichzeitig verbunden,
die Seriennummer aus `adb devices` angeben.

### Release-Build und Signierung

Android installiert nur signierte Apps und nimmt Updates nur an, wenn sie mit demselben Schlüssel signiert sind.
Debug-Builds signiert Gradle automatisch mit einem Debug-Schlüssel; der Play Store nimmt sie nicht an.
Release-Builds brauchen einen eigenen Schlüssel.

| Schlüssel | Wer hat ihn | Wofür |
|---|---|---|
| Debug-Schlüssel | jeder Rechner und jeder CI-Lauf einen eigenen | Entwicklung |
| Upload-Schlüssel | nur wir, außerhalb des Repos; für die CI als GitHub-Secret | signiert die Release-APK und das AAB für den Upload |
| App-Signaturschlüssel | Google (Play App Signing) | signiert die Apps, die der Store ausliefert |

Der Build erzeugt zwei signierte Dateien unter `android/app/build/outputs/`:

- `apk/release/app-release.apk`: zum direkten Installieren.
- `bundle/release/app-release.aab`: zum Hochladen in die Play Console. Google baut daraus die APKs pro Gerät und
  signiert sie mit dem App-Signaturschlüssel.

Weil die Schlüssel verschieden sind, lässt sich eine direkt installierte Release- oder Debug-APK nicht durch die
Store-Version aktualisieren (und umgekehrt): zuerst deinstallieren, dabei gehen die App-Daten verloren.

#### Einmalig: Upload-Schlüssel erzeugen

```sh
mkdir -p ~/Documents/security/dimuli
keytool -genkeypair -v -keystore ~/Documents/security/dimuli/dimuli-upload.jks \
  -alias dimuli-upload -keyalg RSA -keysize 4096 -validity 10000
chmod 600 ~/Documents/security/dimuli/dimuli-upload.jks
```

Schlüsseldatei und Passwort im Passwortmanager und offline sichern, nie ins Repo einchecken. Schlüssel- und
Keystore-Passwort sind gleich (PKCS12). Geht der Upload-Schlüssel verloren, lässt er sich mit Play App Signing in der
Play Console zurücksetzen; direkt installierte APKs lassen sich dann aber nicht mehr aktualisieren.

#### Signiert bauen

```sh
android/scripts/build-release.sh                  # oder mit anderer Schlüsseldatei: -k <datei>
android/scripts/smoke.sh -u -s <SERIAL> android/app/build/outputs/apk/release/app-release.apk   # -u: vorhandene Installation samt App-Daten zuerst entfernen
```

Das Skript fragt das Passwort ab (es landet weder in einer Datei noch in der Shell-Historie), prüft Passwort und Alias,
baut APK und AAB und prüft die APK mit `check-apk.sh`. Die Schlüsseldatei kommt aus `-k`, sonst aus `DIMULI_STORE_FILE`,
sonst `~/Documents/security/dimuli/dimuli-upload.jks`; der Alias aus `DIMULI_KEY_ALIAS`, sonst `dimuli-upload`.

Alternative ohne Abfrage: `android/keystore.properties` (git-ignoriert) anlegen und Gradle direkt aufrufen. Das Passwort
steht dann im Klartext auf der Festplatte, und `build-release.sh` bricht ab, solange die Datei existiert.

```properties
storeFile=/absoluter/pfad/dimuli-upload.jks
storePassword=...
keyAlias=dimuli-upload
keyPassword=...
```

```sh
android/gradlew -p android assembleRelease bundleRelease
```

Statt der Datei gehen auch die Umgebungsvariablen `DIMULI_STORE_FILE`, `DIMULI_STORE_PASSWORD`, `DIMULI_KEY_ALIAS` und
`DIMULI_KEY_PASSWORD`. Ohne vollständige Signierdaten bricht der Release-Build sofort ab.

#### Signatur prüfen

```sh
"$ANDROID_HOME/build-tools/37.0.0/apksigner" verify --print-certs android/app/build/outputs/apk/release/app-release.apk
jarsigner -verify android/app/build/outputs/bundle/release/app-release.aab   # erwartet: „jar verified.“
keytool -list -v -keystore ~/Documents/security/dimuli/dimuli-upload.jks -alias dimuli-upload
```

Der SHA-256-Fingerabdruck der APK muss mit dem des Schlüssels übereinstimmen (`keytool` zeigt ihn mit Doppelpunkten).
Beim AAB ist die Warnung zur ungültigen Zertifikatskette normal, weil das Zertifikat selbst signiert ist.

Weitere Schritte bis zur Veröffentlichung: [`docs/STORE_PLAN.md`](docs/STORE_PLAN.md).

## Lizenz

dimuli steht unter der [Apache License 2.0](LICENSE). Die Lizenzen der verwendeten Bibliotheken
zeigt die App unter „Info“ an (`crates/dimuli-app/licenses/`). Die Bilderkennung nutzt die Modellgewichte YuNet (MIT),
MobileNetV4-small (Apache-2.0) und TinyCLIP (MIT); Herkunft und Lizenztexte stehen in
[`crates/dimuli-app/models/LICENCES.txt`](crates/dimuli-app/models/LICENCES.txt).

## GitHub Actions

Auf `main` laufen bei jedem Push die Modellprüfung (`scripts/check-models.sh`), Formatprüfung, Clippy, die Rust-Tests und die Tests des Vergleichsprogramms `tools/recognition-bench`. Ein Versions-Tag wie `v0.2.0` (auch `0.2.0`) startet nach den Tests den Android-Build für beide ABIs. Die Version in `Cargo.toml` und `android/app/build.gradle.kts` muss dem Tag entsprechen. Zusätzlich zur Debug-APK baut der Job `release-apk` ein signiertes Release. Beim Versions-Tag werden unter [GitHub Releases](https://github.com/mistadave/dimuli/releases) angehängt: `dimuli-<version>.apk`, `dimuli-<version>.aab`, `dimuli-<version>-mapping.txt` (R8-Mapping) und `dimuli-<version>-debug.apk`. Die Dateien bleiben zusätzlich im jeweiligen Actions-Lauf unter **Artifacts** verfügbar. Schlägt einer der beiden Builds fehl, wird nichts veröffentlicht.

Die Debug-APK wird mit dem Debug-Schlüssel des Runners signiert. Für ein Update einer bereits anders signierten Installation ist derselbe Schlüssel erforderlich.

### Ortsdaten veröffentlichen

Ein Tag `maps-JJJJ-MM-TT` startet `.github/workflows/publish-places.yml`: Der Ordner `data/places` dieses Stands wird geprüft und auf GitHub Pages veröffentlicht. Vorgehen und Rücknahme: [`tools/place-data/README.md`](tools/place-data/README.md). Die Daten unter `data/places` stammen aus OpenStreetMap und stehen unter der ODbL (`data/places/NOTICE.txt`), nicht unter der Lizenz des Codes.

Die Desktop-Vorschau lädt Ortsdaten aus diesem Ordner:

```sh
DIMULI_PLACE_PACK_DIR=data/places cargo run -p dimuli-app
```

### Secrets für das Release

Einmalig im Repo hinterlegen (`<datei>` ist der Upload-Keystore):

```sh
gh secret set DIMULI_KEYSTORE_BASE64 < <(base64 -w0 <datei>)
gh secret set DIMULI_STORE_PASSWORD   # fragt das Passwort interaktiv ab
```

Das Passwort gilt für Keystore und Schlüssel (PKCS12), der Alias muss `dimuli-upload` sein. Fehlt ein Secret oder passen
Passwort oder Alias nicht, bricht `release-apk` vor dem Build ab.
