#!/usr/bin/env python3
"""Compare the files a host serves with a local package directory, without following redirects."""

import argparse
import hashlib
import http.client
from pathlib import Path
import ssl
import sys
import time
from urllib.parse import quote, urlsplit

USER_AGENT = "place-data-check"
TIMEOUT_SECONDS = 30


def parse_address(address):
    """Return host, port and path of an HTTPS directory address without a trailing slash."""
    parts = urlsplit(address)
    if (
        not address.startswith("https://") or address.endswith("/") or not parts.hostname
        or parts.username is not None or "?" in address or "#" in address
    ):
        raise ValueError(f"{address!r}: expected https://host[/path] without a trailing slash")
    return parts.hostname, parts.port, parts.path


def fetch_difference(connection, url_path, expected):
    """Request one file; return the number of bytes read, the status and what differs (or None)."""
    connection.request("GET", url_path, headers={"User-Agent": USER_AGENT})
    response = connection.getresponse()
    if response.status != 200:
        connection.close()
        return 0, response.status, f"HTTP {response.status}"
    # One byte more than expected is enough to notice a longer file.
    data = response.read(len(expected) + 1)
    if not response.isclosed():
        connection.close()
    if hashlib.sha256(data).digest() != hashlib.sha256(expected).digest():
        return len(data), 200, f"content differs ({len(data)} bytes, expected {len(expected)})"
    return len(data), 200, None


def check_host(address, directory, ca=None, timeout=TIMEOUT_SECONDS):
    """Fetch every file of the directory and return (files, matching, bytes, differences)."""
    host, port, base = parse_address(address)
    files = sorted(directory.iterdir())
    if not files or any(path.is_symlink() or not path.is_file() for path in files):
        raise ValueError(f"{directory}: expected a non-empty directory of regular files")
    context = ssl.create_default_context(cafile=ca)
    connection = http.client.HTTPSConnection(host, port, timeout=timeout, context=context)
    matching, received, differences = 0, 0, []
    try:
        for path in files:
            expected = path.read_bytes()
            # A host that cannot be reached or has a bad certificate ends the run here.
            if connection.sock is None:
                connection.connect()
            try:
                size, status, difference = fetch_difference(
                    connection, f"{base}/{quote(path.name)}", expected)
            except (OSError, http.client.HTTPException) as error:
                connection.close()
                size, status, difference = 0, None, f"{type(error).__name__}: {error}"
            received += size
            if difference is None:
                matching += 1
                continue
            differences.append(f"{path.name}: {difference}")
            if status == 429:
                differences.append("stopped: the host throttles requests")
                break
    finally:
        connection.close()
    return len(files), matching, received, differences


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("address", help="HTTPS directory address without a trailing slash")
    parser.add_argument("directory", type=Path)
    parser.add_argument("--ca", help="certificate file to trust instead of the system store (tests)")
    args = parser.parse_args()
    started = time.monotonic()
    try:
        files, matching, received, differences = check_host(args.address, args.directory, args.ca)
    except (OSError, ValueError, http.client.HTTPException) as error:
        sys.exit(f"check_host: {error}")
    duration = time.monotonic() - started
    print(f"{matching} of {files} files match, {received} bytes received in {duration:.1f} s")
    for difference in differences:
        print(difference)
    sys.exit(1 if differences else 0)


if __name__ == "__main__":
    main()
