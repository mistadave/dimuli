#!/usr/bin/env python3
"""Check a maps tag and its package directory and copy the directory into the site."""

import argparse
import datetime
from pathlib import Path
import re
import shutil
import struct
import sys

from verify import check_publishable

TAG = re.compile(r"maps-([0-9]{4}-[0-9]{2}-[0-9]{2})")


def check_tag(tag):
    """Accept exactly maps-YYYY-MM-DD with a date that exists."""
    match = TAG.fullmatch(tag)
    if not match:
        raise ValueError(f"tag {tag!r} does not have the form maps-YYYY-MM-DD")
    try:
        datetime.date.fromisoformat(match[1])
    except ValueError as error:
        raise ValueError(f"tag {tag!r} has an invalid date") from error


def build_site(tag, source, target):
    """Copy the verified source directory to the target, which must not exist yet."""
    check_tag(tag)
    check_publishable(source)
    if target.exists() or target.is_symlink():
        raise ValueError(f"{target}: already exists")
    shutil.copytree(source, target, symlinks=True)
    check_publishable(target)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag", required=True, help="git tag, maps-YYYY-MM-DD")
    parser.add_argument("source", type=Path)
    parser.add_argument("target", type=Path)
    args = parser.parse_args()
    try:
        build_site(args.tag, args.source, args.target)
    except (OSError, ValueError, struct.error) as error:
        sys.exit(f"build_site: {error}")
    print(f"site built in {args.target}")


if __name__ == "__main__":
    main()
