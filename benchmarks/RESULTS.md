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
  in `crates/cleansync-api/tests/adaptive_stress.rs` confirms zero data divergence
  across `Fixed(1)`, `Fixed(4)`, and `Auto` for both `TwoWay` and `Custom` modes.

## Recorded Gaps & Untested Hardware Matrix

The following environments were not available on this single Windows 11 NVMe host and
remain explicitly marked **untested** until run on dedicated hardware / CI runners:

- Cold-cache multi-gigabyte sustained transfers (cache flush requires admin privileges).
- Rotational HDD, SATA SSD, removable USB flash/SSD, and high-latency SMB/NFS shares.
- Separate physical source vs destination devices.
- Native Linux (`ext4`/`btrfs`) and macOS (`APFS`) benchmark runs.
- Side-by-side comparison against FreeFileSync on identical hardware and datasets.
- Hardware-verified SSD media-type detection (currently defaults conservatively to `Unknown`
  without elevated privileges; users on fast SSDs can select fixed `4` in Settings →
  **Copies per device** or `--copy-concurrency 4`).
