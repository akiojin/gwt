#!/usr/bin/env python3
"""Move the debug symbols of a release build out of the binaries that ship.

release-flow FR-I04-1 / developer-mode FR-018: every release keeps its symbols
under the build ID of each binary, and what users download holds none. A stack
that an OS tool captured on a user's machine carries that ID and addresses;
without the symbols of the same build it cannot be read.

Run after the build and before signing. For each binary it writes the symbol
file to `--out`, leaves the binary stripped in place, and checks that both
sides carry the same ID. `index.json` lists the IDs.

| Platform | Symbol file | ID |
| --- | --- | --- |
| macOS | `<name>.dSYM` | Mach-O UUID |
| Linux | `<name>.debug` | GNU build ID |
| Windows | `<name>.pdb` | PDB GUID and age |

The symbols name functions, files and lines. With `--names-only` they name
functions: the formal release is built without line tables, because fat LTO
with them needs about all the memory of a runner (docs/build-profiles.md).

Any missing piece fails the build: a release whose stacks cannot be read is
noticed only when someone needs them.
"""

from __future__ import annotations

import argparse
import json
import re
import shutil
import struct
import subprocess
import sys
import uuid
from pathlib import Path


class SymbolError(RuntimeError):
    """Raised when a binary and its symbols cannot be separated and matched."""


def run(*command: str | Path) -> str:
    done = subprocess.run(
        [str(part) for part in command], capture_output=True, text=True, check=False
    )
    if done.returncode != 0:
        raise SymbolError(f"{command[0]} failed: {done.stderr.strip() or done.stdout.strip()}")
    return done.stdout


def macho_uuid(path: Path) -> str:
    found = re.findall(r"^UUID: ([0-9A-F-]{36}) ", run("dwarfdump", "--uuid", path), re.MULTILINE)
    if len(found) != 1:
        raise SymbolError(f"{path.name}: expected one UUID, found {len(found)}")
    return found[0]


def elf_build_id(path: Path) -> str:
    found = re.search(r"Build ID: ([0-9a-f]+)", run("readelf", "-n", path))
    if not found:
        raise SymbolError(f"{path.name} has no build ID")
    return found.group(1)


def pe_pdb_id(image: bytes) -> tuple[uuid.UUID, int]:
    """The PDB GUID and age in a PE file's CodeView record."""
    if image[:2] != b"MZ":
        raise SymbolError("not a PE file")
    pe = struct.unpack_from("<I", image, 0x3C)[0]
    if image[pe : pe + 4] != b"PE\0\0":
        raise SymbolError("not a PE file")
    sections, optional_size = struct.unpack_from("<H12xH", image, pe + 6)
    optional = pe + 24
    # The data directories start later in PE32+ than in PE32; entry 6 is debug.
    directories = optional + (112 if image[optional : optional + 2] == b"\x0b\x02" else 96)
    rva, size = struct.unpack_from("<II", image, directories + 6 * 8)
    for index in range(sections):
        virtual_size, address, raw_size, raw = struct.unpack_from(
            "<IIII", image, optional + optional_size + index * 40 + 8
        )
        if address <= rva < address + max(virtual_size, raw_size):
            start = raw + rva - address
            break
    else:
        raise SymbolError("the executable has no debug directory")
    for entry in range(start, start + size, 28):
        kind, _, _, offset = struct.unpack_from("<IIII", image, entry + 12)
        if kind == 2 and image[offset : offset + 4] == b"RSDS":
            guid = uuid.UUID(bytes_le=image[offset + 4 : offset + 20])
            return guid, struct.unpack_from("<I", image, offset + 20)[0]
    raise SymbolError("the executable names no PDB")


def split_macos(binary: Path, out: Path, lines: bool) -> tuple[Path, str]:
    symbols = out / f"{binary.name}.dSYM"
    if lines:
        # rustc makes this one (split-debuginfo=packed); its object files are
        # gone by now. The path in the target directory is a link into deps/.
        source = binary.with_name(f"{binary.name}.dSYM")
        if not source.is_dir():
            raise SymbolError(f"{source.name} was not built")
        shutil.copytree(source, symbols)
    else:
        run("dsymutil", binary, "-o", symbols)
    dwarf = list((symbols / "Contents/Resources/DWARF").iterdir())
    if len(dwarf) != 1:
        raise SymbolError(f"{symbols.name} holds {len(dwarf)} files, expected one")
    # Drop Cargo's hash from the name.
    kept = dwarf[0].rename(dwarf[0].with_name(binary.name))
    if " T _main" not in run("nm", kept):
        raise SymbolError(f"{symbols.name} names no functions")
    # Without flags `strip` keeps only what an executable needs at run time,
    # which is what `strip = true` asks rustc to do.
    run("strip", binary)
    identity = macho_uuid(binary)
    if macho_uuid(symbols) != identity:
        raise SymbolError(f"{symbols.name} belongs to another build")
    return symbols, identity


def split_linux(binary: Path, out: Path, lines: bool) -> tuple[Path, str]:
    symbols = out / f"{binary.name}.debug"
    run("objcopy", "--only-keep-debug", "--compress-debug-sections", binary, symbols)
    sections = run("readelf", "-SW", symbols)
    if ".symtab" not in sections or (lines and ".debug_line" not in sections):
        raise SymbolError(f"{binary.name} was built without debug information")
    run("strip", "--strip-all", binary)
    identity = elf_build_id(binary)
    if elf_build_id(symbols) != identity:
        raise SymbolError(f"{symbols.name} belongs to another build")
    return symbols, identity


def split_windows(binary: Path, out: Path, lines: bool) -> tuple[Path, str]:
    # The linker already wrote the symbols, with or without lines, to a file.
    del lines
    source = binary.with_suffix(".pdb")
    if not source.is_file():
        raise SymbolError(f"{source.name} was not built")
    guid, age = pe_pdb_id(binary.read_bytes())
    if guid.bytes_le not in source.read_bytes():
        raise SymbolError(f"{source.name} belongs to another build")
    symbols = out / source.name
    shutil.copy2(source, symbols)
    return symbols, f"{guid.hex.upper()}{age:X}"


SPLIT = {"darwin": split_macos, "linux": split_linux, "win32": split_windows}


def collect(
    bin_dir: Path, names: list[str], out: Path, version: str, platform: str, lines: bool = True
) -> dict:
    split = SPLIT[sys.platform]
    suffix = ".exe" if sys.platform == "win32" else ""
    out.mkdir(parents=True, exist_ok=True)
    binaries = []
    for name in names:
        binary = bin_dir / f"{name}{suffix}"
        symbols, identity = split(binary, out, lines)
        binaries.append({"binary": binary.name, "id": identity, "symbols": symbols.name})
        print(f"{binary.name}: {identity} ({binary.stat().st_size:,} bytes to ship)")
    index = {"version": version, "platform": platform, "lines": lines, "binaries": binaries}
    (out / "index.json").write_text(json.dumps(index, indent=2) + "\n", encoding="utf-8")
    return index


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--bin-dir", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--version", required=True)
    parser.add_argument("--platform", required=True)
    parser.add_argument("--names-only", action="store_true")
    parser.add_argument("names", nargs="+")
    args = parser.parse_args()
    try:
        collect(args.bin_dir, args.names, args.out, args.version, args.platform, not args.names_only)
    except (SymbolError, OSError) as error:
        print(f"::error::release symbols: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
