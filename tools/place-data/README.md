# Place directories

Place names are derived from © OpenStreetMap contributors under the
[Open Database License 1.0](https://opendatacommons.org/licenses/odbl/1-0/).
See the [OpenStreetMap copyright notice](https://www.openstreetmap.org/copyright).

The source of the Swiss directory is the [Geoapify Swiss OSM archive](https://www.geoapify.com/data-share/localities/ch.zip).
The imported archive has SHA-256 `1cbece6fdc4143bbbc99405a57a921cf93cb759dc4ff7fca7e44d08fe8d65ed9`.
The adapted database is available in `android/app/src/main/assets/places/CH.dat`,
under the same license.

```sh
python3 tools/place-data/export.py ch.zip android/app/src/main/assets/places/CH.dat
```

The export keeps named cities, towns, villages and hamlets. It merges nearby
point and area representations of the same kind and name. The file begins
with `DPL1` and a little-endian unsigned 32-bit record count. Each row holds
signed 32-bit latitude and longitude in 1/100,000 of a degree, an unsigned byte
for the place type, an unsigned byte for the UTF-8 name length, and the name.
Rows are sorted by latitude, then longitude, type and name.

## Optional packages

`countries.tsv` is the country list of the full catalogue: country code,
continent code (AF, AS, EU, NA, OC or SA) and German display name. Switzerland
is bundled and therefore not listed. The names come from the CLDR data in the
JDK (German locale); the continents follow UN M49.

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

Set `DIMULI_PLACE_PACK_URL` to the HTTPS directory URL without a trailing slash
when building the Android app. A build with no configured URL still provides
its Swiss directory. The URL is compiled into the app and the app does not
follow redirects, so the files have to be served directly and the URL has to
stay stable across catalogue updates.

1. Upload the new package files, `NOTICE.txt` and `sources.tsv`. Package names
   contain their hash, so this overwrites nothing that is in use.
2. Keep a copy of the published `catalog.tsv`, then replace it as a whole (upload
   under another name and rename, where the host allows it).
3. To roll back, restore the previous `catalog.tsv`. No new export is needed as
   long as its package files are still on the host.

Keep at least the preceding catalogue and its package files available.
`verify.py ./host-copy --catalogue ./host-copy/catalog.prev.tsv` checks that an
older catalogue is still complete.
