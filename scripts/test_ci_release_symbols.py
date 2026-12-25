"""Tests for scripts/release_symbols.py (release-flow FR-I04-1, AC-I04-1)."""

from __future__ import annotations

import json
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
import uuid
from pathlib import Path

import release_symbols as rs

GUID = uuid.UUID("0a1b2c3d-4e5f-6071-8293-a4b5c6d7e8f9")


def pe_file(record: bytes) -> bytes:
    """A PE32+ file with one section that holds a debug directory entry."""
    image = bytearray(0x400)
    image[:2] = b"MZ"
    struct.pack_into("<I", image, 0x3C, 0x80)
    image[0x80:0x84] = b"PE\0\0"
    struct.pack_into("<H", image, 0x86, 1)
    struct.pack_into("<H", image, 0x94, 240)
    image[0x98:0x9A] = b"\x0b\x02"
    struct.pack_into("<II", image, 0x98 + 112 + 48, 0x1000, 28)
    struct.pack_into("<IIII", image, 0x98 + 240 + 8, 0x100, 0x1000, 0x200, 0x200)
    struct.pack_into("<IIII", image, 0x200 + 12, 2, len(record), 0x1040, 0x240)
    image[0x240 : 0x240 + len(record)] = record
    return bytes(image)


class PdbIdentity(unittest.TestCase):
    def test_reads_the_guid_and_age_of_the_codeview_record(self) -> None:
        record = b"RSDS" + GUID.bytes_le + struct.pack("<I", 2) + b"gwt.pdb\0"
        self.assertEqual(rs.pe_pdb_id(pe_file(record)), (GUID, 2))

    def test_an_executable_without_a_pdb_is_refused(self) -> None:
        with self.assertRaises(rs.SymbolError):
            rs.pe_pdb_id(pe_file(b"NONE" + bytes(24)))


@unittest.skipUnless(
    sys.platform == "linux" and all(map(shutil.which, ("cc", "objcopy", "strip", "readelf"))),
    "needs the Linux toolchain",
)
class LinuxSplit(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        (self.root / "app.c").write_text(
            "int named_step(int n) { return n + 1; }\nint main(void) { return named_step(-1); }\n"
        )

    def build(self, *flags: str) -> None:
        subprocess.run(
            ["cc", *flags, "-Wl,--build-id", "app.c", "-o", "app"], cwd=self.root, check=True
        )

    def test_the_binary_ships_without_symbols_and_the_kept_file_names_its_functions(self) -> None:
        self.build()
        index = rs.collect(self.root, ["app"], self.root / "out", "1.2.3", "linux-x86_64")
        app, kept = self.root / "app", self.root / "out" / "app.debug"
        subprocess.run([app], check=True)
        sections = rs.run("readelf", "-SW", app)
        self.assertNotIn(".symtab", sections)
        self.assertNotIn(".debug_", sections)
        self.assertIn("named_step", rs.run("readelf", "-sW", kept))
        entry = index["binaries"][0]
        self.assertEqual(entry["id"], rs.elf_build_id(kept))
        self.assertEqual(json.loads((self.root / "out" / "index.json").read_text()), index)

    def test_a_binary_that_was_stripped_already_is_refused(self) -> None:
        self.build("-s")
        with self.assertRaises(rs.SymbolError):
            rs.collect(self.root, ["app"], self.root / "out", "1.2.3", "linux-x86_64")


if __name__ == "__main__":
    unittest.main()
