#!/usr/bin/env python3
"""Tests for the publication checks, the maps tags and the host check."""

import hashlib
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest

from build_site import build_site, check_tag
from check_host import check_host, parse_address
from export import SCALE, write_records
from verify import check, check_publishable, read_package

TOOLS = Path(__file__).resolve().parent
WORKFLOWS = TOOLS.parent.parent / ".github" / "workflows"
NOTICE = "Place names (c) OpenStreetMap contributors\n"


def add_package(directory, code, name, latitude=46):
    """Write a one-record package and return its catalogue row and path."""
    rows = [(int(latitude * SCALE), 7 * SCALE, 1, name.encode("utf-8"))]
    draft = directory / "draft"
    write_records(rows, draft)
    data = draft.read_bytes()
    digest = hashlib.sha256(data).hexdigest()
    path = draft.rename(directory / f"{code}-{digest}.dat")
    bounds = [f"{latitude:.5f}", "7.00000"] * 2
    return "\t".join([code, "EU", name, str(len(data)), digest, *bounds]), path


def write_catalogue(path, *rows):
    path.write_text("\n".join(("DPC1", *rows)) + "\n", encoding="utf-8")


def make_directory(parent):
    directory = parent / "places"
    directory.mkdir()
    row, package = add_package(directory, "AA", "Alpha")
    write_catalogue(directory / "catalog.tsv", row)
    (directory / "NOTICE.txt").write_text(NOTICE, encoding="utf-8")
    return directory, package


def tag_filters(workflow):
    """Return the tag filters of a workflow file (block list of quoted strings)."""
    text = (WORKFLOWS / workflow).read_text(encoding="utf-8")
    block = re.search(r"^ +tags:\n((?: +- .*\n)+)", text, re.MULTILINE)
    return re.findall(r"- '([^']*)'", block[1]) if block else []


def filter_regex(pattern):
    """Translate a GitHub filter pattern; ?, + and [] keep their regex meaning."""
    parts = re.findall(r"\*\*|\*|\[[^\]]*\]|[?+]|.", pattern)
    translated = {"**": ".*", "*": "[^/]*"}
    return re.compile("".join(
        translated.get(part) or (part if part in "?+" or part.startswith("[") else re.escape(part))
        for part in parts))


def matches(filters, tag):
    return any(filter_regex(pattern).fullmatch(tag) for pattern in filters)


class TemporaryDirectoryTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.temp = Path(temporary.name)
        self.directory, self.package = make_directory(self.temp)


class PublishableTest(TemporaryDirectoryTest):
    def assert_rejected(self, message):
        with self.assertRaisesRegex(ValueError, message):
            check_publishable(self.directory)

    def test_complete_directory_is_accepted(self):
        check_publishable(self.directory)

    def test_wrong_checksum_is_rejected(self):
        data = self.package.read_bytes()
        self.package.write_bytes(data[:-1] + b"b")
        self.assert_rejected("AA: size or checksum differs")

    def test_symbolic_link_is_rejected(self):
        outside = self.temp / "outside"
        outside.write_text("secret", encoding="utf-8")
        (self.directory / "sources.tsv").symlink_to(outside)
        self.assert_rejected("sources.tsv: symbolic link")

    def test_linked_directory_is_rejected(self):
        link = self.temp / "link"
        link.symlink_to(self.directory)
        with self.assertRaisesRegex(ValueError, "link: symbolic link"):
            check_publishable(link)

    def test_additional_file_is_rejected(self):
        (self.directory / "notes.txt").write_text("draft", encoding="utf-8")
        self.assert_rejected("notes.txt: unexpected file")

    def test_subdirectory_is_rejected(self):
        (self.directory / "old").mkdir()
        self.assert_rejected("old: not a regular file")

    def test_missing_package_is_rejected(self):
        self.package.unlink()
        self.assert_rejected("catalog.tsv: package is missing")

    def test_catalogue_without_entries_is_rejected(self):
        write_catalogue(self.directory / "catalog.tsv")
        self.assert_rejected("catalog.tsv: no entries")

    def test_empty_directory_is_rejected(self):
        for path in self.directory.iterdir():
            path.unlink()
        self.assert_rejected("catalog.tsv is missing")

    def test_missing_notice_is_rejected(self):
        (self.directory / "NOTICE.txt").unlink()
        self.assert_rejected("NOTICE.txt is missing")

    def test_package_name_outside_the_directory_is_rejected(self):
        write_catalogue(self.directory / "catalog.tsv", "../x\tEU\tX\t1\tabc\t0\t0\t0\t0")
        self.assert_rejected("catalog.tsv: invalid row")

    def test_previous_catalogue_keeps_its_packages(self):
        row, _ = add_package(self.directory, "BB", "Beta")
        write_catalogue(self.directory / "catalog.prev.tsv", row)
        check_publishable(self.directory)

    def test_previous_catalogue_needs_its_packages(self):
        row, package = add_package(self.directory, "BB", "Beta")
        write_catalogue(self.directory / "catalog.prev.tsv", row)
        package.unlink()
        self.assert_rejected("catalog.prev.tsv: package is missing")

    def test_only_strict_verification_rejects_additional_files(self):
        (self.directory / "notes.txt").write_text("draft", encoding="utf-8")
        command = [sys.executable, "-B", str(TOOLS / "verify.py"), str(self.directory)]
        self.assertEqual(subprocess.run(command, capture_output=True).returncode, 0)
        strict = subprocess.run(command + ["--strict"], capture_output=True, text=True)
        self.assertNotEqual(strict.returncode, 0)
        self.assertIn("notes.txt: unexpected file", strict.stderr)


class CatalogueRuleTest(TemporaryDirectoryTest):
    """The rules of Pack::from_line and parse_catalog in the app."""

    def setUp(self):
        super().setUp()
        self.catalogue = self.directory / "catalog.tsv"
        self.row = self.catalogue.read_text(encoding="utf-8").split("\n")[1]

    def with_field(self, index, value):
        fields = self.row.split("\t")
        fields[index] = value
        return "\t".join(fields)

    def assert_accepted(self, text):
        self.catalogue.write_bytes(text.encode("utf-8"))
        self.assertEqual(len(check(self.directory, self.catalogue)), 1)
        check_publishable(self.directory)

    def assert_rejected(self, row, message):
        write_catalogue(self.catalogue, row)
        with self.assertRaisesRegex(ValueError, message):
            check(self.directory, self.catalogue)

    def test_invalid_country_code_is_rejected(self):
        for code in ("aa", "A", "AAA", "A1", "\u00c4A", ""):
            with self.subTest(code=code):
                self.assert_rejected(self.with_field(0, code), "invalid country code")

    def test_empty_name_is_rejected(self):
        self.assert_rejected(self.with_field(2, ""), "AA: invalid name")

    def test_name_is_limited_to_120_utf8_bytes(self):
        self.assert_accepted(f"DPC1\n{self.with_field(2, 60 * chr(0xe4))}\n")
        self.assert_rejected(self.with_field(2, 60 * "\u00e4" + "a"), "AA: invalid name")

    def test_control_character_in_the_name_is_rejected(self):
        for char in ("\0", "\r", "\x1c", "\x7f", "\x85", "\x9f"):
            with self.subTest(char=char):
                self.assert_rejected(self.with_field(2, f"A{char}B"), "AA: invalid name")

    def test_only_line_feeds_end_a_line(self):
        for char in ("\u2028", "\u2029", "\u00a0"):
            with self.subTest(char=char):
                self.assert_accepted(f"DPC1\n{self.with_field(2, f'A{char}B')}\n")

    def test_line_endings_of_the_app_are_accepted(self):
        for text in (f"DPC1\r\n{self.row}\r\n", f"DPC1\n{self.row}"):
            with self.subTest(text=text):
                self.assert_accepted(text)

    def test_carriage_return_without_line_feed_is_kept(self):
        self.catalogue.write_bytes(f"DPC1\n{self.row}\r".encode("utf-8"))
        with self.assertRaisesRegex(ValueError, "AA: bounds differ"):
            check(self.directory, self.catalogue)
        self.catalogue.write_bytes(f"DPC1\r{self.row}\n".encode("utf-8"))
        with self.assertRaisesRegex(ValueError, "unsupported catalogue"):
            check(self.directory, self.catalogue)

    def test_size_takes_only_ascii_digits_and_a_plus_sign(self):
        size = self.row.split("\t")[3]
        self.assert_accepted(f"DPC1\n{self.with_field(3, '+0' + size)}\n")
        arabic = size.translate({ord("0") + digit: 0x660 + digit for digit in range(10)})
        for value in (f" {size}", f"{size} ", f"{size[0]}_{size[1:]}", arabic):
            with self.subTest(value=value):
                self.assert_rejected(self.with_field(3, value), "AA: invalid size")

    def test_checksum_must_be_64_lowercase_hex_digits(self):
        digest = self.row.split("\t")[4]
        for value in ("../x", digest.upper(), digest[:-1], digest + "0"):
            with self.subTest(value=value):
                self.assert_rejected(self.with_field(4, value), "AA: invalid checksum")

    def test_latitude_below_the_south_pole_is_rejected(self):
        row, _ = add_package(self.directory, "BB", "Beta", -90)
        write_catalogue(self.catalogue, row)
        check(self.directory, self.catalogue)
        row, package = add_package(self.directory, "BB", "Beta", -90.5)
        write_catalogue(self.catalogue, row)
        with self.assertRaisesRegex(ValueError, f"{package.name}: invalid record"):
            check(self.directory, self.catalogue)

    def test_switzerland_is_accepted_like_any_country(self):
        row, _ = add_package(self.directory, "CH", "Schweiz")
        write_catalogue(self.catalogue, self.row, row)
        self.assertEqual([entry[0] for entry in check(self.directory, self.catalogue)], ["AA", "CH"])
        check_publishable(self.directory)


class PackageRuleTest(TemporaryDirectoryTest):
    """The rules of Directory::parse in the app."""

    def test_control_character_in_a_place_name_is_rejected(self):
        for char in ("\0", "\t", "\n", "\x1c", "\x7f", "\x85", "\x9f"):
            with self.subTest(char=char):
                _, package = add_package(self.directory, "BB", f"A{char}B")
                with self.assertRaisesRegex(ValueError, f"{package.name}: invalid record"):
                    read_package(package)

    def test_unprintable_place_name_without_control_characters_is_accepted(self):
        for char in ("\u00a0", "\u200d", "\u2028"):
            with self.subTest(char=char):
                _, package = add_package(self.directory, "BB", f"A{char}B")
                read_package(package)


class SiteTest(TemporaryDirectoryTest):
    def test_site_is_a_copy_of_the_directory(self):
        target = self.temp / "site" / "places"
        build_site("maps-2026-12-29", self.directory, target)
        self.assertEqual(
            {path.name: path.read_bytes() for path in target.iterdir()},
            {path.name: path.read_bytes() for path in self.directory.iterdir()})

    def test_existing_target_is_rejected(self):
        with self.assertRaisesRegex(ValueError, "already exists"):
            build_site("maps-2026-12-29", self.directory, self.temp)

    def test_invalid_tag_creates_no_site(self):
        target = self.temp / "site"
        with self.assertRaisesRegex(ValueError, "form maps-YYYY-MM-DD"):
            build_site("v0.5.1", self.directory, target)
        self.assertFalse(target.exists())


class TagTest(unittest.TestCase):
    def test_dated_maps_tag_is_valid(self):
        check_tag("maps-2026-12-29")

    def test_impossible_date_is_invalid(self):
        with self.assertRaisesRegex(ValueError, "invalid date"):
            check_tag("maps-2026-13-01")

    def test_other_forms_are_invalid(self):
        for tag in ("maps-2026-12-29b", "maps-2026-1-2", "xmaps-2026-12-29", "v0.5.1",
                    "maps-2026-12-29\n"):
            with self.subTest(tag=tag), self.assertRaisesRegex(ValueError, "form maps-YYYY-MM-DD"):
                check_tag(tag)

    def test_app_build_and_publication_tags_do_not_overlap(self):
        app, maps = tag_filters("ci.yml"), tag_filters("publish-places.yml")
        self.assertTrue(app and maps)
        self.assertTrue(matches(app, "v0.5.0"))
        self.assertFalse(matches(app, "maps-2026-12-29"))
        self.assertTrue(matches(maps, "maps-2026-12-29"))
        self.assertFalse(matches(maps, "v0.5.0"))


class HostTest(TemporaryDirectoryTest):
    @classmethod
    def setUpClass(cls):
        temporary = tempfile.TemporaryDirectory()
        cls.addClassCleanup(temporary.cleanup)
        cls.certificates = Path(temporary.name)
        cls.cert, cls.key = cls.certificates / "cert.pem", cls.certificates / "key.pem"
        subprocess.run(
            ["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
             "-subj", "/CN=127.0.0.1", "-addext", "subjectAltName=IP:127.0.0.1",
             "-keyout", str(cls.key), "-out", str(cls.cert)],
            check=True, capture_output=True)

    def setUp(self):
        super().setUp()
        self.mode = self.temp / "mode"
        self.mode.write_text("ok", encoding="utf-8")
        server = subprocess.Popen(
            [sys.executable, "-B", str(TOOLS / "test_server.py"), str(self.directory),
             str(self.cert), str(self.key), str(self.mode), str(self.temp / "log"), "0"],
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        self.addCleanup(self.stop, server)
        ready = server.stdout.readline().strip()
        self.assertTrue(ready.startswith("ready on 127.0.0.1:"), "test server did not start")
        self.address = f"https://127.0.0.1:{ready.rpartition(':')[2]}"

    @staticmethod
    def stop(server):
        server.terminate()
        server.wait(timeout=10)
        server.stdout.close()

    def check(self, mode, timeout=10):
        self.mode.write_text(mode, encoding="utf-8")
        return check_host(self.address, self.directory, str(self.cert), timeout)

    def assert_every_file_differs(self, mode, reason, timeout=10):
        files, matching, _, differences = self.check(mode, timeout)
        self.assertEqual((matching, len(differences)), (0, files))
        for difference in differences:
            self.assertRegex(difference, reason)

    def test_identical_host_passes(self):
        files, matching, received, differences = self.check("ok")
        self.assertEqual((matching, differences), (files, []))
        self.assertEqual(received, sum(path.stat().st_size for path in self.directory.iterdir()))

    def test_changed_content_is_reported(self):
        self.assert_every_file_differs("corrupt", "content differs")

    def test_shortened_content_is_reported(self):
        self.assert_every_file_differs("truncate", "content differs")

    def test_server_error_is_reported(self):
        self.assert_every_file_differs("fail", "HTTP 500")

    def test_stalled_transfer_is_reported(self):
        self.assert_every_file_differs("stall:1", "TimeoutError", timeout=0.5)

    def test_redirect_is_reported_and_not_followed(self):
        self.assert_every_file_differs("redirect", "HTTP 302")
        self.assertNotIn("redirected'", (self.temp / "log").read_text(encoding="utf-8"))

    def test_throttling_stops_the_check(self):
        _, matching, _, differences = self.check("ratelimit")
        self.assertEqual(matching, 0)
        self.assertEqual(len(differences), 2)
        self.assertIn("HTTP 429", differences[0])
        self.assertIn("stopped", differences[1])
        log = (self.temp / "log").read_text(encoding="utf-8")
        self.assertEqual(log.count("GET "), 1)

    def test_command_line_fails_on_a_difference(self):
        self.mode.write_text("corrupt", encoding="utf-8")
        result = subprocess.run(
            [sys.executable, "-B", str(TOOLS / "check_host.py"), self.address,
             str(self.directory), "--ca", str(self.cert)],
            capture_output=True, text=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn("0 of 3 files match", result.stdout)


class AddressTest(unittest.TestCase):
    def test_only_https_without_trailing_slash_is_accepted(self):
        self.assertEqual(parse_address("https://example.org/places"),
                         ("example.org", None, "/places"))
        for address in ("http://example.org/places", "https://example.org/places/",
                        "https://", "https://example.org/places?x=1"):
            with self.subTest(address=address), self.assertRaisesRegex(ValueError, "expected https"):
                parse_address(address)


if __name__ == "__main__":
    unittest.main()
