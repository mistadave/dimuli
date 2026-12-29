# Place directories

Place names are derived from © OpenStreetMap contributors under the
[Open Database License 1.0](https://opendatacommons.org/licenses/odbl/1-0/).
See the [OpenStreetMap copyright notice](https://www.openstreetmap.org/copyright).

The source of the Swiss directory is the [Geoapify Swiss OSM archive](https://www.geoapify.com/data-share/localities/ch.zip).
The imported archive has SHA-256 `1cbece6fdc4143bbbc99405a57a921cf93cb759dc4ff7fca7e44d08fe8d65ed9`.
The adapted database is published as the Swiss package in `data/places`
(`CH-<sha256>.dat`), under the same license. Switzerland is a normal country
package like the others and no longer meant to be shipped with the app.

A single archive can be exported on its own:

```sh
python3 -B tools/place-data/export.py ch.zip ./CH.dat
```

The export keeps named cities, towns, villages and hamlets. It merges nearby
point and area representations of the same kind and name. The file begins
with `DPL1` and a little-endian unsigned 32-bit record count. Each row holds
signed 32-bit latitude and longitude in 1/100,000 of a degree, an unsigned byte
for the place type, an unsigned byte for the UTF-8 name length, and the name.
Rows are sorted by latitude, then longitude, type and name.

## Optional packages

`countries.tsv` is the country list of the full catalogue: country code,
continent code (AF, AS, EU, NA, OC or SA) and German display name. The names
come from the CLDR data in the JDK (German locale); the continents follow UN
M49.

Fetch the source archives from
`https://www.geoapify.com/data-share/localities/<cc>.zip` into a directory
outside the repository, using lowercase country codes (for example `it.zip`).
Fetch one file at a time with a pause in between, send a generic User-Agent,
and stop if the site refuses or throttles requests.

Export and verify:

```sh
python3 -B tools/place-data/catalog.py tools/place-data/countries.tsv ./archives ./packages
python3 -B tools/place-data/verify.py ./packages
```

The output contains one checksum-addressed file per country, `catalog.tsv`,
`sources.tsv` with the source and export hashes, `skipped.tsv` and the ODbL
notice `NOTICE.txt`. The export aborts on a country that cannot be packaged.
With `--skip-rejected` it leaves the country out and records it in
`skipped.tsv`. The app rejects packs over 12 MiB and catalogues over 128 KiB
or 260 entries.

`verify.py` checks the limits, the format, size, SHA-256 and bounds of every
package and the notice, and prints packages, bytes and records per continent
and for the world. The app addresses world and continents as groups of country
files, so these sums are the download sizes of the groups.

## Publishing and rollback

The published files are the ones under `data/places`: the packages,
`catalog.tsv`, optionally `catalog.prev.tsv`, `NOTICE.txt`, `sources.tsv` and
`skipped.tsv`. GitHub Pages serves them at
`https://dimuli.dstaeheli.ch/places`. This address is compiled into the app and
the app does not follow redirects, so the files have to be served directly and
the address has to stay stable.

Nothing is published without the owner's approval. Publishing means pushing a
tag `maps-YYYY-MM-DD` (exactly this form, with a real date). The workflow
`.github/workflows/publish-places.yml` then runs, on the files of that tag:

```sh
python3 -B tools/place-data/test_publishing.py
python3 -B tools/place-data/build_site.py --tag "$GITHUB_REF_NAME" data/places site/places
```

`build_site.py` rejects a tag of another form, a missing package, a catalogue
without entries, any file no catalogue refers to, symbolic links and
subdirectories, and checks every package as `verify.py --strict` does. Only then
is the site deployed, all files at once. Each deployment replaces the whole site.

After the deployment, compare every published file with the folder:

```sh
python3 -B tools/place-data/check_host.py https://dimuli.dstaeheli.ch/places data/places
```

Any other answer than 200 (also a redirect) or a different checksum makes it
fail; it stops at once if the host throttles requests.

To refresh the data:

1. Export into a directory outside the repository (see above).
2. In `data/places`, rename `catalog.tsv` to `catalog.prev.tsv` and keep the
   packages it refers to. Delete the previous `catalog.prev.tsv` and the
   packages that only it referred to.
3. Copy the new export into `data/places`. Package names contain their hash, so
   this overwrites no package that is in use.
4. `python3 -B tools/place-data/verify.py --strict data/places`
5. Commit, get the owner's approval and push a new `maps-` tag.

To roll back, push a new `maps-` tag on the earlier commit, or run that commit's
workflow run again. There is one tag per day. Repeat a failed run in the web
interface; never move a tag that has been pushed.

One-time repository settings: "GitHub Actions" as the Pages source, the custom
domain, and a deployment rule of the environment `github-pages` that allows tags
`maps-*`.

The app build needs no `DIMULI_PLACE_PACK_URL`. The variable only overrides the
built-in address for tests; `android/scripts/build-release.sh` ignores it, and
`android/scripts/check-apk.sh` rejects a release APK without the built-in
address.

## Test server

`test_server.py` serves a directory over HTTPS on `127.0.0.1` for tests:

```sh
python3 -B tools/place-data/test_server.py ./packages cert.pem key.pem mode.txt server.log 8443
```

`mode.txt` is read for every request and selects `ok`, `fail`, `truncate`,
`corrupt`, `redirect`, `ratelimit`, `stall:<bytes>`, `slow:<bytes per second>`
or `slowfail:<bytes per second>`, optionally followed by a file name prefix.
