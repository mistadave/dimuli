#!/usr/bin/env python3
"""Generate immutable place files and their catalogue from country archives."""

import argparse
import hashlib
from pathlib import Path
import tempfile

from export import SCALE, load_records, write_records


GROUPS = ("AF", "AS", "EU", "NA", "OC", "SA")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("countries", type=Path, help="TSV: ISO alpha-2, continent code, display name")
    parser.add_argument("archives", type=Path, help="Directory with ISO alpha-2 country ZIPs")
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    catalogue = ["DPC1"]
    provenance = ["country\tsource_sha256\tpackage_sha256"]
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
            rows = load_records(source)
            if not rows:
                raise ValueError(f"{code}: no named settlements found")
            data = work / f"{code}.dat"
            write_records(rows, data)
            digest = hashlib.sha256(data.read_bytes()).hexdigest()
            bounds = [min(row[0] for row in rows), min(row[1] for row in rows),
                      max(row[0] for row in rows), max(row[1] for row in rows)]
            catalogue.append("\t".join([code, continent, name, str(data.stat().st_size), digest,
                                        *(f"{value / SCALE:.5f}" for value in bounds)]))
            provenance.append(f"{code}\t{hashlib.sha256(source.read_bytes()).hexdigest()}\t{digest}")
            data.replace(args.output / f"{code}-{digest}.dat")
        catalog = work / "catalog.tsv"
        catalog.write_text("\n".join(catalogue) + "\n", encoding="utf-8")
        (args.output / "sources.tsv").write_text("\n".join(provenance) + "\n", encoding="utf-8")
        catalog.replace(args.output / catalog.name)


if __name__ == "__main__":
    main()
