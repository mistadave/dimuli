#!/usr/bin/env python3
"""Convert a Geoapify OSM country archive to a dimuli place directory."""

import argparse
from collections import defaultdict
import json
import math
from pathlib import Path
import struct
import unicodedata
from zipfile import ZipFile


PLACE_KINDS = {"city": 1, "town": 2, "village": 3, "hamlet": 4}
SCALE = 100_000
MAX_NAME_BYTES = 240


def record(item):
    name = item.get("name")
    kind = PLACE_KINDS.get(item.get("type"))
    point = item.get("location")
    if not isinstance(name, str) or kind is None or not isinstance(point, list) or len(point) != 2:
        return None
    name = unicodedata.normalize("NFC", name.strip())
    if not name or any(unicodedata.category(char) == "Cc" for char in name):
        return None
    encoded = name.encode("utf8")
    lon, lat = point
    if (
        len(encoded) > MAX_NAME_BYTES
        or not all(isinstance(value, (int, float)) and math.isfinite(value) for value in point)
        or abs(lat) > 90
        or abs(lon) > 180
    ):
        return None
    return (round(lat * SCALE), round(lon * SCALE), kind, encoded)


def load_records(source):
    nodes = defaultdict(set)
    areas = set()
    with ZipFile(source) as archive:
        for filename in sorted(archive.namelist()):
            if not filename.endswith(".ndjson"):
                continue
            with archive.open(filename) as items:
                for line in items:
                    item = json.loads(line)
                    row = record(item)
                    if row is None:
                        continue
                    lat, lon, kind, name = row
                    if item.get("osm_type") == "node":
                        nodes[kind, name].add((lat, lon))
                    else:
                        areas.add(row)
    rows = {(lat, lon, kind, name) for (kind, name), centers in nodes.items() for lat, lon in centers}
    for lat, lon, kind, name in areas:
        # Coalesce nearby representations of the same settlement, keeping distinct namesakes.
        if not any(
            abs(lat - y) <= 900 and abs(lon - x) <= 1_300
            for y, x in nodes.get((kind, name), ())
        ):
            rows.add((lat, lon, kind, name))
    return sorted(rows)


def write_records(rows, path):
    if len(rows) > 500_000:
        raise ValueError(f"{path.name}: directory exceeds the supported record count")
    with path.open("wb") as output:
        output.write(struct.pack("<4sI", b"DPL1", len(rows)))
        for lat, lon, kind, name in rows:
            output.write(struct.pack("<iiBB", lat, lon, kind, len(name)))
            output.write(name)
    if path.stat().st_size > 12 * 1024 * 1024:
        raise ValueError(f"{path.name}: directory exceeds the supported byte count")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    rows = load_records(args.source)
    write_records(rows, args.output)
    print(f"{len(rows)} places, {args.output.stat().st_size} bytes")


if __name__ == "__main__":
    main()
