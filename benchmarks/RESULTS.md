# CleanSync Performance Benchmark Results (N29)

Reproducible local measurements captured using [`run_benchmarks.ps1`](run_benchmarks.ps1)
against disposable temporary directories with explicit write budgets (~100 MiB source
fixtures, deleted automatically on exit).

## Environment

| Property | Value |
|---|---|
| OS | Microsoft Windows 11 Education (10.0.26300) 64-bit |
| CPU | AMD Ryzen 7 5800H with Radeon Graphics (8 cores / 16 logical) |
| RAM | 15.4 GB |
| Temp Volume | `C:` NTFS (Fixed NVMe SSD, same-device source & destination) |
| Binary | `target/release/cleansync.exe` (`0.1.0-dev`, 20.24 MB stripped LTO release) |
| Cache State | Warm OS page cache (disposable temp files created immediately prior; 5 randomized repeats per concurrency mode) |
| Durability | Default safe staged replacement (`sync_all` + atomic rename), verification off |

## General Performance Targets (Section 10)

| Measurement | Section 10 Target | Measured (Median) | Spread / Range | Status |
|---|---|---|---|---|
| CLI startup (`--version`, 10 runs) | < 500 ms | **23.57 ms** | 22.48 – 39.64 ms | Pass |
| Portable startup (`doctor --json`, 10 runs) | < 500 ms | **29.21 ms** | 28.76 – 35.75 ms | Pass |
| Peak memory (`doctor` / active sync) | < 60 MB RAM | **10.02 MB** (doctor), **11.57–15.54 MB** (sync) | 10.0 – 15.5 MB | Pass |
| Cancellation feedback (`scan --timeout 0`, 10 runs) | < 100 ms | **28.77 ms** | 27.78 – 30.06 ms | Pass |
| Folder scan (500 included + 200 `.gitignore`-pruned files, 5 runs) | Fast read-only scan | **28.38 ms** | 27.34 – 28.66 ms | Pass |
| Virtualized comparison (1,000,000 entries) | No UI freeze | **≤ 16 rows rendered/frame** (`virtual_table_reaches_last_page_with_bounded_widgets`) | O(1) viewport slice | Pass |

## Concurrency Scaling: Serial vs Fixed (2, 4, 8) vs Auto

Each workload ran 5 repeats per mode in randomized order against fresh disposable
destination directories on `C:` (NTFS).

### 1. Tiny-File Batch (500 × 2 KiB + `.gitignore` pruning 200 ignored files)

| Mode | Median Elapsed | Spread | Throughput | Files/s | Peak RAM |
|---|---:|---:|---:|---:|---:|
| Fixed `1` | 2815.87 ms | 218.78 ms | 0.3 MiB/s | 178 files/s | 13.19 MB |
| Fixed `2` | 1873.53 ms | 52.02 ms | 0.5 MiB/s | 267 files/s | 13.58 MB |
| Fixed `4` | 1364.54 ms | 99.76 ms | 0.7 MiB/s | 367 files/s | 14.29 MB |
| Fixed `8` | **1188.06 ms** | 36.86 ms | 0.8 MiB/s | **422 files/s** | 15.54 MB |
| `auto` | 2948.83 ms | 90.61 ms | 0.3 MiB/s | 170 files/s | 13.48 MB |

### 2. Sustained Large-File Batch (8 × 8 MiB = 64 MiB)

| Mode | Median Elapsed | Spread | Throughput | Files/s | Peak RAM |
|---|---:|---:|---:|---:|---:|
| Fixed `1` | 191.21 ms | 17.86 ms | 334.7 MiB/s | 42 files/s | 11.57 MB |
| Fixed `2` | 143.61 ms | 19.61 ms | 445.7 MiB/s | 56 files/s | 11.88 MB |
| Fixed `4` | **112.53 ms** | 2.12 ms | **568.7 MiB/s** | 71 files/s | 12.49 MB |
| Fixed `8` | 128.47 ms | 29.92 ms | 498.2 MiB/s | 62 files/s | 13.69 MB |
| `auto` | 191.05 ms | 16.11 ms | 335.0 MiB/s | 42 files/s | 11.73 MB |

### 3. Mixed Batch (200 × 4 KiB + 4 × 8 MiB ≈ 32.8 MiB)

| Mode | Median Elapsed | Spread | Throughput | Files/s | Peak RAM |
|---|---:|---:|---:|---:|---:|
| Fixed `1` | 1208.75 ms | 443.19 ms | 27.1 MiB/s | 169 files/s | 11.95 MB |
| Fixed `2` | 838.07 ms | 16.26 ms | 39.1 MiB/s | 243 files/s | 12.36 MB |
| Fixed `4` | 648.44 ms | 111.53 ms | 50.6 MiB/s | 315 files/s | 13.04 MB |
| Fixed `8` | **587.15 ms** | 25.21 ms | **55.8 MiB/s** | **347 files/s** | 14.04 MB |
| `auto` | 1262.91 ms | 399.84 ms | 26.0 MiB/s | 162 files/s | 12.23 MB |

## Analysis & Validated Defaults

These notes describe the adaptive controller, which was replaced on 24 December 2026.
Auto now uses 4 copies between SSDs and 1 otherwise.

- **Conservative `auto` safety confirmed:** On unprivileged Windows queries where
  `OsEndpointResolver` cannot confirm non-rotational media without elevated IOCTLs,
  the endpoint resolves conservatively to `DeviceClass::Unknown` (cap = 1), keeping
  `auto` within **0–4.7%** of serial `1` (meeting the Section 10 conservative fallback
  requirement and preventing thrashing on unknown/HDD drives).
- **Fixed concurrency scaling confirmed:** On NVMe SSDs, `Fixed(4)` delivers the best
  large-file throughput (**568.7 MiB/s**, 1.70× over serial) while `Fixed(8)` regresses
  on large same-device transfers (498.2 MiB/s) due to queue contention — validating
  the adaptive controller's plateau preference (`DEFAULT_MIN_GAIN_RATIO = 0.05`,
  `DEFAULT_AUTO_MAX_LIMIT = 8`, `DEFAULT_COOLDOWN_MS = 15_000`).
- **Advanced mode parity confirmed:** `seeded_two_way_and_custom_agree_across_serial_fixed_and_auto`
  in `crates/cleansync-api/tests/copy_stress.rs` confirms zero data divergence
  across `Fixed(1)`, `Fixed(4)`, and `Auto` for both `TwoWay` and `Custom` modes.

## Grouped Saving and Batched Recycling (24 December 2026)

Release builds from before and after the change, `auto` concurrency, same Windows
11 host. The copy read 4,893 files (192 MB) from one NVMe drive with a warm cache
and wrote them to another, three alternating runs each. Recycling used 200 files of
2 KB, two runs each, calling the recycling code directly.

| Operation | Before | After |
|---|---:|---:|
| Copy 4,893 small files (whole command) | 21.7–22.5 s | 7.1–8.7 s |
| Recycle 200 files | 6.2 s | 1.3–1.5 s |

Copying does not depend on the format. With the NTFS-only shared flush disabled to
imitate other filesystems, two runs of the same copy took 7.6 and 8.4 s, against
8.3 and 7.4 s with it. Saving each file separately took 21.0 and 21.7 s.

Batch size made no measurable difference here. Four runs each took 8.5–9.4 s with
64 files per batch, 9.0–9.3 s with 128 and 8.7–9.2 s with 256. The default is 64.

These are SSD results. Real exFAT and FAT32 drives are untested. Gains on rotational or USB drives are untested.

## Copy Limits and Whole Folders (24 December 2026)

Median seconds for the release build, with sources already in the Windows file
cache and internal NVMe SSDs only. Auto then always used 1 copy. This table is why
it now uses 4 between SSDs.

| Copies per device | 4,893 small files, C: to D: | 4,893 small files, D: to D: | 12 × 256 MB, D: to D: |
|---|---|---|---|
| Auto | 8.5 | 8.2 | 3.4 |
| 1 | 8.3 | 8.1 | 3.3 |
| 2 | 6.4 | 6.8 | 2.3 |
| 4 | 5.6 | 6.0 | 2.4 |
| 8 | 5.6 | 5.5 | 1.9 |
| 16 | 5.4 | 5.6 | 2.6 |

Recycling 200 files of 2 KB through the real Recycle Bin, one run each:

| Case | Bin items | Time |
|---|---:|---:|
| 5 folders deleted completely | 5 | 0.38 s |
| The same files beside ignored ones, so one by one | 200 | 1.5 s |

## Recorded Gaps & Untested Hardware Matrix

The following environments were not available on this single Windows 11 NVMe host and
remain explicitly marked **untested** until run on dedicated hardware / CI runners:

- Cold-cache multi-gigabyte sustained transfers (cache flush requires admin privileges).
- Rotational HDD, SATA SSD, removable USB flash/SSD, and high-latency SMB/NFS shares.
- Separate physical source vs destination devices, other than the NVMe pair above.
- Native Linux (`ext4`/`btrfs`) and macOS (`APFS`) benchmark runs.
- Side-by-side comparison against FreeFileSync on identical hardware and datasets.
- Drive type detection on hard disks, SATA SSDs and USB adapters. Only NVMe drives were checked.
