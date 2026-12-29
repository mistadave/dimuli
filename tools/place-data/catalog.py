#!/usr/bin/env python3
"""Generate immutable place files and their catalogue from country archives."""

import argparse
import hashlib
from pathlib import Path
import tempfile
from zipfile import BadZipFile

from export import SCALE, load_records, write_records


GROUPS = ("AF", "AS", "EU", "NA", "OC", "SA")
# The app rejects larger catalogues (see place_packages.rs).
MAX_ENTRIES = 260
MAX_CATALOG_BYTES = 128 * 1024
NOTICE = """Place names (c) OpenStreetMap contributors, available under the
Open Database License 1.0: https://opendatacommons.org/licenses/odbl/1-0/
Copyright notice: https://www.openstreetmap.org/copyright

The .dat files next to this notice are the adapted database, offered under the
same license. sources.tsv lists the hash of every source archive and package.
"""


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("countries", type=Path, help="TSV: ISO alpha-2, continent code, display name")
    parser.add_argument("archives", type=Path, help="Directory with ISO alpha-2 country ZIPs")
    parser.add_argument("output", type=Path)
    parser.add_argument("--skip-rejected", action="store_true",
                        help="leave out countries that cannot be packaged and list them in skipped.tsv")
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    catalogue = ["DPC1"]
    provenance = ["country\tsource_sha256\tpackage_sha256"]
    skipped = ["country\treason"]
    used = set()
    with tempfile.TemporaryDirectory(dir=args.output) as work_dir:
        work = Path(work_dir)
        for line in sorted(args.countries.read_text(encoding="utf-8").splitlines()):
            code, continent, name = line.split("\t")
            if (
                len(code) != 2 or not code.isascii() or not code.isalpha() or not code.isupper()
                or code == "CH" or code in used or continent not in GROUPS
                or not name.strip() or len(name.encode("utf-8")) > 120
            ):
                raise ValueError(f"invalid country row: {line!r}")
            used.add(code)
            source = args.archives / f"{code.lower()}.zip"
            data = work / f"{code}.dat"
            try:
                rows = load_records(source)
                if not rows:
                    raise ValueError("no named settlements found")
                size = 8 + sum(10 + len(row[3]) for row in rows)
                try:
                    write_records(rows, data)
                except ValueError as error:
                    raise ValueError(f"{error} ({len(rows)} records, {size} bytes)") from error
            except (OSError, ValueError, BadZipFile) as error:
                if not args.skip_rejected:
                    raise
                skipped.append(f"{code}\t{type(error).__name__}: {error}")
                continue
            digest = hashlib.sha256(data.read_bytes()).hexdigest()
            bounds = [min(row[0] for row in rows), min(row[1] for row in rows),
                      max(row[0] for row in rows), max(row[1] for row in rows)]
            catalogue.append("\t".join([code, continent, name, str(data.stat().st_size), digest,
                                        *(f"{value / SCALE:.5f}" for value in bounds)]))
            provenance.append(f"{code}\t{hashlib.sha256(source.read_bytes()).hexdigest()}\t{digest}")
            data.replace(args.output / f"{code}-{digest}.dat")
        text = "\n".join(catalogue) + "\n"
        if len(catalogue) - 1 > MAX_ENTRIES or len(text.encode("utf-8")) > MAX_CATALOG_BYTES:
            raise ValueError("catalogue exceeds the limits of the app")
        catalog = work / "catalog.tsv"
        catalog.write_text(text, encoding="utf-8")
        (args.output / "NOTICE.txt").write_text(NOTICE, encoding="utf-8")
        (args.output / "skipped.tsv").write_text("\n".join(skipped) + "\n", encoding="utf-8")
        (args.output / "sources.tsv").write_text("\n".join(provenance) + "\n", encoding="utf-8")
        catalog.replace(args.output / catalog.name)


if __name__ == "__main__":
    main()
