#!/usr/bin/env python3
"""Check a package directory against its catalogue, as the app would read it."""

import argparse
from collections import Counter
import hashlib
from pathlib import Path
import re
import struct
import unicodedata

from catalog import GROUPS, MAX_CATALOG_BYTES, MAX_ENTRIES
from export import SCALE

MAX_PACK_BYTES = 12 * 1024 * 1024
MAX_RECORDS = 500_000
# The current catalogue and the preceding one, which older app sessions may still use.
CATALOGUES = ("catalog.tsv", "catalog.prev.tsv")
METADATA_FILES = CATALOGUES + ("NOTICE.txt", "sources.tsv", "skipped.tsv")
# The limits of Pack::from_line in place_packages.rs.
MAX_CATALOG_NAME_BYTES = 120
COUNTRY_CODE = re.compile(r"[A-Z]{2}")
SIZE = re.compile(r"\+?[0-9]+")
DIGEST = re.compile(r"[0-9a-f]{64}")
PACKAGE_NAME = re.compile(r"[A-Z]{2}-[0-9a-f]{64}\.dat")


def has_control(text):
    """Return whether the text holds a control character, as char::is_control in the app."""
    # No control character is printable; the cheap test spares millions of place names the rest.
    return not text.isprintable() and any(unicodedata.category(char) == "Cc" for char in text)


def read_package(path):
    data = path.read_bytes()
    magic, count = struct.unpack_from("<4sI", data)
    if magic != b"DPL1" or count > MAX_RECORDS or len(data) > MAX_PACK_BYTES:
        raise ValueError(f"{path.name}: unsupported header or size")
    offset, previous, rows = 8, -90 * SCALE, []
    for _ in range(count):
        lat, lon, kind, length = struct.unpack_from("<iiBB", data, offset)
        offset += 10
        name = data[offset:offset + length].decode("utf-8")
        offset += length
        if not (previous <= lat <= 90 * SCALE and abs(lon) <= 180 * SCALE and 1 <= kind <= 4
                and len(name.encode("utf-8")) == length <= 240 and name.strip()
                and not has_control(name)):
            raise ValueError(f"{path.name}: invalid record")
        previous = lat
        rows.append((lat, lon))
    if offset != len(data):
        raise ValueError(f"{path.name}: trailing bytes")
    return data, rows


def catalogue_lines(raw):
    """Split like Rust's str::lines: only at LF, dropping a CR before it."""
    *lines, last = raw.decode("utf-8").split("\n")
    lines = [line.removesuffix("\r") for line in lines]
    return lines + [last] if last else lines


def check_row(code, continent, name, size, digest):
    """Apply the rules of the app to the text fields of one catalogue row."""
    if not COUNTRY_CODE.fullmatch(code) or code == "CH":
        raise ValueError(f"{code}: invalid country code")
    if continent not in GROUPS:
        raise ValueError(f"{code}: unknown continent")
    if not name or len(name.encode("utf-8")) > MAX_CATALOG_NAME_BYTES or has_control(name):
        raise ValueError(f"{code}: invalid name")
    # int() alone would also take spaces, underscores and non-ASCII digits.
    if not SIZE.fullmatch(size):
        raise ValueError(f"{code}: invalid size")
    # Checked before the digest becomes part of a path.
    if not DIGEST.fullmatch(digest):
        raise ValueError(f"{code}: invalid checksum")


def check(directory, catalogue):
    """Return (code, continent, bytes, records) for every entry of the catalogue."""
    raw = catalogue.read_bytes()
    lines = catalogue_lines(raw)
    if len(raw) > MAX_CATALOG_BYTES or not lines or lines[0] != "DPC1" or len(lines) > MAX_ENTRIES + 1:
        raise ValueError("unsupported catalogue")
    if "OpenStreetMap" not in (directory / "NOTICE.txt").read_text(encoding="utf-8"):
        raise ValueError("NOTICE.txt lacks the attribution")
    entries = []
    for line in lines[1:]:
        code, continent, name, size, digest, *bounds = line.split("\t")
        if len(bounds) != 4:
            raise ValueError(f"{code}: invalid row")
        check_row(code, continent, name, size, digest)
        data, rows = read_package(directory / f"{code}-{digest}.dat")
        if len(data) != int(size) or hashlib.sha256(data).hexdigest() != digest:
            raise ValueError(f"{code}: size or checksum differs")
        real = [min(row[0] for row in rows), min(row[1] for row in rows),
                max(row[0] for row in rows), max(row[1] for row in rows)]
        if [f"{value / SCALE:.5f}" for value in real] != bounds:
            raise ValueError(f"{code}: bounds differ")
        entries.append((code, continent, len(data), len(rows)))
    if any(count > 1 for count in Counter(entry[0] for entry in entries).values()):
        raise ValueError("duplicate country")
    return entries


def listed_packages(catalogue):
    """Return the package file names the catalogue refers to."""
    names = set()
    for line in catalogue_lines(catalogue.read_bytes())[1:]:
        fields = line.split("\t")
        name = f"{fields[0]}-{fields[4]}.dat" if len(fields) > 4 else ""
        if not PACKAGE_NAME.fullmatch(name):
            raise ValueError(f"{catalogue.name}: invalid row")
        names.add(name)
    return names


def check_publishable(directory):
    """Check that the directory holds complete catalogues and nothing that must not go online."""
    if directory.is_symlink():
        raise ValueError(f"{directory.name}: symbolic link")
    present = set()
    for path in sorted(directory.iterdir()):
        # The Pages upload resolves links, so a link could publish any file of the runner.
        if path.is_symlink():
            raise ValueError(f"{path.name}: symbolic link")
        if not path.is_file():
            raise ValueError(f"{path.name}: not a regular file")
        present.add(path.name)
    for name in ("catalog.tsv", "NOTICE.txt"):
        if name not in present:
            raise ValueError(f"{name} is missing")
    allowed = set(METADATA_FILES)
    for name in CATALOGUES:
        if name not in present:
            continue
        packages = listed_packages(directory / name)
        if not packages:
            raise ValueError(f"{name}: no entries")
        missing = sorted(packages - present)
        if missing:
            raise ValueError(f"{name}: package is missing: {missing[0]}")
        check(directory, directory / name)
        allowed |= packages
    unexpected = sorted(present - allowed)
    if unexpected:
        raise ValueError(f"{unexpected[0]}: unexpected file")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--catalogue", type=Path, help="default: catalog.tsv in the directory")
    parser.add_argument("--strict", action="store_true",
                        help="also require that the directory can be published as it is")
    args = parser.parse_args()
    if args.strict:
        check_publishable(args.directory)
    entries = check(args.directory, args.catalogue or args.directory / "catalog.tsv")
    print("group\tpackages\tbytes\trecords")
    for group in GROUPS + ("world",):
        chosen = [entry for entry in entries if group == "world" or entry[1] == group]
        print(f"{group}\t{len(chosen)}\t{sum(e[2] for e in chosen)}\t{sum(e[3] for e in chosen)}")


if __name__ == "__main__":
    main()
