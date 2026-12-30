# Development build profiles

Issue [#4824](https://github.com/akiojin/gwt/issues/4824) reduces development
and test build cost without changing optimization levels or release profiles.
The release profile was changed separately; see [Release profile](#release-profile).
The test profile inherits the development profile.

## Settings and tradeoffs

- Workspace crates use `debug = "line-tables-only"`: backtraces retain source
  file and line locations, but full debugger variable/type information is omitted.
- Dependencies use `debug = false`. Dependency source locations and full debug
  information are deliberately omitted; workspace backtrace locations remain.
- `x86_64-pc-windows-msvc` uses the Rust toolchain's `rust-lld` linker. This
  target setting applies to release builds too. Other targets keep their default
  linker. The existing `incremental = false` setting is unchanged.

For a debugging session needing full symbols, temporarily override the relevant
Cargo profile settings instead of making full dependency symbols the default.

The existing panic-catching test
`cli::hook::envelope::tests::stop_additional_context_panics_in_debug_and_falls_back_in_release`
passes with `RUST_BACKTRACE=full`. Its backtrace retains workspace frames at
`crates/gwt/src/cli/hook/envelope.rs:178`, `:246`, and `:360` under the adopted
profile and linker, confirming file/line information beyond the panic header.

## Local profile comparison

Measured on Windows on 2026-10-02, source `31d91a720`, Rust 1.95.0,
LLVM 22.1.2, and `CARGO_BUILD_JOBS=8`. Each cold run used a separate, empty
target directory with the registry and toolchain already cached. The command
was `cargo test -p gwt --no-run --locked` with that directory and the candidate
profile overrides. Warm runs immediately repeated the same command.
All four profile candidates used the default MSVC linker during this comparison.

| Candidate | Cold seconds (two runs) | Warm seconds (two runs) | Mean target bytes |
| --- | --- | --- | ---: |
| Original full debug | 291.199 / 347.237 | 1.173 / 1.112 | 22,614,207,216 |
| Workspace line tables only | 240.946 / 256.411 | 1.089 / 1.076 | 13,015,222,492 |
| Dependency debug disabled | 265.313 / 272.186 | 1.151 / 1.122 | 15,522,693,670 |
| Both profile changes | 210.419 / 208.102 | 1.111 / 1.073 | 5,537,599,791 |

The combined profile reduces mean cold time from 319.218 to 209.260 seconds
(34.45%) and target size by 75.51%. Workspace-only and dependency-only mean
cold reductions are 22.10% and 15.81%. The combined candidate exceeds the 10%
adoption threshold in both paired samples (27.74% and 40.07%); no extra
borderline samples were needed. The PM's 2026-10-01 ruling permits the two
profile settings to be evaluated as one candidate. No candidate was retained
below the threshold. Warm timings near one second do not establish a meaningful
speed improvement.

Size is the sum of file lengths under the target directory, counting hard-linked
paths separately, rather than allocated disk blocks. The formal host-exclusive
run recorded zero external compiler CPU time and zero external compiler duration
for all eight trials. Record: `vrr-e7290e38c9a94845a880f3af4754da80`.

## Windows linker comparison

After adopting the profiles, two alternating trials linked the `gwtd` binary
with MSVC 14.50.35717 and `rust-lld`. Each trial removed its own executable
outputs to force a real link. Dependency compilation was warmed beforehand.
Both linkers received `/TIME`; the numbers below are their native total elapsed
link time, excluding Rust compilation and Cargo overhead.

| Linker | First link (seconds) | Second link (seconds) | Mean (seconds) |
| --- | ---: | ---: | ---: |
| MSVC | 2.484 | 2.500 | 2.492 |
| rust-lld | 1.736 | 1.761 | 1.7485 |

The 29.84% mean link-time reduction exceeds the 10% adoption threshold, so
`rust-lld` is retained. Each sample requires an actual, positive native timing
and successful link; a cached Cargo invocation cannot qualify. External build
monitoring accepted all trials. Record: `vrr-c1bfce5838104597b6eff7bfbff0e604`.

With both profiles and `rust-lld` enabled, a final independent empty-target
run on the same source took 200.51 seconds cold and 1.31 seconds warm, with
5,597,305,665 target bytes. External compiler CPU/duration remained zero.
This final-set sample is 37.19% faster than the original two-run cold mean;
the separate profile and native linker comparisons above determine adoption.

## Release profile

Release candidates and the formal release are built with the same settings,
`[profile.release]` in `Cargo.toml`: thin LTO with 16 codegen units. What ships
is then built as the candidate that was tried.

Until v9.187.0 the formal release had fat LTO with one unit. No candidate could
show what that did: on 2026-12-30 its Windows build took 48:41 for `gwtd` and
ended after 63 more minutes with `rustc-LLVM ERROR: out of memory` on a runner
with 16 GB, while the candidate of the same source took 36 minutes and at
most 9.5 GB in one rustc. On macOS it
took 72 to 77 minutes instead of 24 to 31. The program did not get faster for it.
The comparison below built `gwt-core` and the other libraries, then
`gwtd`, then `gwt`, without a cache, on two GitHub-hosted macOS arm64 runners
(3 cores, 7 GB) on 2026-12-25.

| Setting | Libraries | `gwtd` | `gwt` | Total | `gwt` size | Swap used |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| fat, 1 unit | 28:25 | 8:58 | 19:39 | 57:02 | 61.3 MB | 215 MB |
| thin, 16 units | 10:55 | 4:53 | 7:43 | 23:31 | 74.4 MB | 0 |

The CPU cost of the lighter setting was compared on Linux x86_64 with programs
built both ways. Instructions were counted once with callgrind and do not vary
between runs. CPU time is the smallest of 12 interleaved runs, because the
machine was shared.

| Workload | Instructions, fat | Instructions, thin | Change | CPU time, fat / thin |
| --- | ---: | ---: | ---: | ---: |
| Scan and read 3,000 session records (`session_ledger_measure`) | 1,490 M | 1,541 M | +3.4% | 1,430 / 1,403 ms |
| Load and save 2,700 Works (`work_items_save_probe`) | 32,125 M | 31,420 M | -2.2% | 1,657 / 1,423 ms |
| Parse 60,000 colored terminal lines (`vt100`) | 1,965 M | 1,952 M | -0.7% | 487 / 503 ms |

A CPU share of 5% would move by at most 0.2 points if all of it were the first
workload.
Compressed, `gwtd` is 23.6 MB instead of 22.3 MB on Linux.

### Unwinding instead of aborting on a panic

The lanes of the terminal `gwtd` need `panic = "unwind"` (spec `project-lanes`,
NF-003). Cargo sets it for a whole program and all its libraries. Compared on
Linux x86_64 on 2026-12-26 with thin LTO and 16 units; `gwtd` is stripped.

| | `abort` | `unwind` | Change |
| --- | ---: | ---: | ---: |
| `gwtd` | 64.6 MB | 75.5 MB | +16.9% |
| `gwtd`, compressed | 24.7 MB | 29.3 MB | +18.6% |
| Instructions, 300 session records read 10 times | 395 M | 402 M | +1.6% |
| CPU time, 3,000 session records read 10 times | 657 ms | 687 ms | +4.6% |
| CPU time, load and save 2,700 Works | 778 ms | 760 ms | -2.3% |

CPU time is the smallest of 8 interleaved runs on a shared machine. The size is
the price, so the profile changes only once a lane's answer is used.

With `unwind`, `gwt::end_on_panic` still ends the process on every panic outside
a lane. A program made of `gwt-lanes` alone was built with fat LTO both ways:
with `unwind` a panicking lane left the other lane answering, and a panic on
another thread, or in code that catches it, ended the process with SIGABRT. With
`abort` all three ended it.

### Symbols of a release

`release.yml` builds without stripping and takes the symbols out afterwards
(`docs/release-symbols.md`). Building for that was measured on GitHub-hosted
runners without a cache on 2026-12-25. "Memory" is the largest rustc process;
the Linux runner has 15.7 GB. The two binaries were built one after the other
on Linux with fat LTO, and together otherwise.

| Runner | LTO | Line tables | Build | Memory |
| --- | --- | --- | ---: | ---: |
| Linux x86_64 | thin | no | 16:13 | |
| Linux x86_64 | thin | yes | 14:18 | |
| Windows x86_64 | thin | no | 31:06 | |
| Windows x86_64 | thin | yes | 25:48 | |
| macOS arm64, `gwtd` only | thin | no | 17:28 and 14:37 | |
| macOS arm64, `gwtd` only | thin | yes | 19:43 | |
| Linux x86_64 | fat | no | 26:22 | 8.4 GB |
| Linux x86_64 | fat | workspace crates only | 26:37 | 13.4 GB |
| Linux x86_64 | fat | yes | 29:08 | 14.7 GB |

The three macOS builds ran on one machine in the order no, yes, no. The other
rows are one machine each, and machines differ by more than the line tables
cost. On macOS, whose jobs decide how long a candidate takes, they cost about
a quarter. With fat LTO and both binaries at once they ended the Linux build:
the runner was shut down.

A build without line tables still names every function on macOS and Linux, so
`release.yml` leaves them out there. A PDB names our functions only with them.
What ships is stripped and has the same size either way.

## CI observation and reproduction

Linux Build and Windows Check compare profile/configuration changes using
`python scripts/measure-build-profile.py measure --base HEAD^`. On pull requests,
the checkout is GitHub's merge commit and its first parent is the base branch.
For another local comparison, pass an explicit baseline revision with `--base`.

The script applies baseline profiles and Cargo configuration to the same current
source and lockfile, uses independent empty target directories, and measures
cold/warm `cargo test -p gwt --no-run --locked` time and target bytes for both
settings. It restores the original file bytes, records toolchain/settings and
exit codes, and removes only its own temporary directories. Results appear in
the job summary and `build-profile-Linux` / `build-profile-Windows` artifacts.

These observations have a 15-minute limit and are non-blocking. They add no
test execution suite and do not replace the existing required checks on Linux,
Windows, and macOS. A timed-out, failed, incomplete, or unrestored comparison
is not acceptance evidence; inspect `valid_for_comparison` and all four runs.
The local acceptance suite includes full Windows tests for `gwt-core` and `gwt`
with all features, a workspace backtrace location check, and a release build
to exercise the linker outside the development profile.
