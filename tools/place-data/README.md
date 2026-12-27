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

Store source archives as lowercase country codes (for example `it.zip`).
Supply a tab-separated list of country code, continent code and German display
name, one row per advertised country. Supported continent codes are AF, AS,
EU, NA, OC and SA. Switzerland is bundled.

```sh
python3 -B tools/place-data/catalog.py countries.tsv ./archives ./packages
```

The output contains one checksum-addressed file per country, `catalog.tsv`,
and `sources.tsv` for the corresponding source and export hashes. The app
addresses world and continents as groups of country files. Use local fixtures
to verify catalogue and package behaviour before hosting the files.

Set `DIMULI_PLACE_PACK_URL` to the HTTPS directory URL without a trailing slash
when building the Android app. A build with no configured URL still provides
its Swiss directory. Keep the URL stable across catalogue updates. For an
update, place the new immutable files and provenance on the host first, then
replace the catalogue. Keep the preceding catalogue and its package files
available so a publish can be rolled back. Include the ODbL notice with the
published catalogue and provide access to the adapted package files.
