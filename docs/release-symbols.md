# Release symbols

What users download holds no debug symbols, so a stack that an OS tool captured
on their machine shows addresses only. Every release build keeps its symbols
as artifacts of its `Release` run, one per platform: 90 days for a formal
release, 14 days for a candidate (`specs/release/release-flow.md`, FR-I04-1 to
FR-I04-3).

## Get the symbols of a version

```bash
tag=vX.Y.Z-rc.N
sha=$(git rev-list -n 1 "$tag")
run=$(gh run list --workflow release.yml --commit "$sha" --json databaseId --jq '.[0].databaseId')
gh run download "$run" --name symbols-macos-aarch64
tar -xzf symbols-macos-aarch64.tar.gz
cat symbols/index.json
```

The symbols name functions. Those of Windows also give files and lines.

The platforms are `linux-x86_64`, `linux-aarch64`, `macos-x86_64`,
`macos-aarch64` and `windows-x86_64`. Releases before this was added have none.

`index.json` lists the build ID of `gwt` and `gwtd`. Compare it with the ID in
the report first; symbols of another build give wrong names without a warning.

| Platform | ID in the report |
| --- | --- |
| macOS | UUID next to `gwt` under "Binary Images" in a `sample`, `spindump` or crash report |
| Linux | `readelf -n gwt`, or `coredumpctl info` |
| Windows | PDB GUID and age in WinDbg `!lmi gwt` |

## Read addresses

macOS, with the load address from "Binary Images":

```bash
atos -arch arm64 -o symbols/gwt.dSYM/Contents/Resources/DWARF/gwt -l 0x104a00000 0x104b2c1f0
```

Linux, with an address relative to the start of the binary:

```bash
addr2line -Cfe symbols/gwt.debug 0x12c1f0
```

Windows: put `gwt.pdb` in a folder and add that folder to the debugger's symbol
path (`.sympath+ <folder>` in WinDbg).
