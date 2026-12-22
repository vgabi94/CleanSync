use std::{fs, num::NonZeroUsize};

use cleansync_api::{
    ADAPTIVE_CONTROLLER_VERSION, AdaptiveConfig, AdaptiveCoordinator, AdaptiveHintStore,
    AdaptiveReason, CachedHint, CopyConcurrency, DEFAULT_CACHE_TTL_SECS, DeviceBudget, DeviceClass,
    DeviceId, DirectedPair, EndpointDevice, HintKey, PairController, ResourceLimits,
    WindowObservation, WorkloadClass,
};

const MIB: u64 = 1024 * 1024;

fn ssd(name: &str) -> EndpointDevice {
    EndpointDevice {
        id: DeviceId::Resolved(name.into()),
        class: DeviceClass::Ssd,
    }
}

fn hdd(name: &str) -> EndpointDevice {
    EndpointDevice {
        id: DeviceId::Resolved(name.into()),
        class: DeviceClass::Hdd,
    }
}

fn unknown() -> EndpointDevice {
    EndpointDevice {
        id: DeviceId::UnknownShared,
        class: DeviceClass::Unknown,
    }
}

fn large_win(now_ms: u64, mib_per_sec: u64, backlog: usize, active: usize) -> WindowObservation {
    WindowObservation {
        now_ms,
        useful_bytes: mib_per_sec * MIB * 3,
        completed_files: 6,
        duration_ms: 3_000,
        backlog,
        active_copies: active,
        workload: WorkloadClass::LargeFiles,
        distorted: false,
        pressure_or_stall: false,
        avg_latency_ms: 10,
    }
}

/// Matrix row 1 + gain threshold boundaries:
/// Stable rates 320, 485, 540, 545 MiB/s at limits 1..=4 -> reach 3, probe 4,
/// return to 3 and respect 15s cooldown. Also verifies 4.99% rejected, 5.00% accepted,
/// and 5.01% accepted.
#[test]
fn trace_matrix_stable_plateau_gain_boundaries_and_cooldown() {
    let cfg = AdaptiveConfig::default();
    let mut ctrl = PairController::new(
        ssd("nvme0"),
        ssd("nvme1"),
        CopyConcurrency::Auto,
        WorkloadClass::LargeFiles,
        100,
        16,
        0,
        None,
        cfg,
    );
    assert_eq!(ctrl.effective_limit(), 1);

    let rate_for = |limit: usize| match limit {
        1 => 320,
        2 => 485,
        3 => 540,
        _ => 545,
    };

    let mut now = 0u64;
    // Two 3s baseline windows at 1 -> baseline established -> probe 2.
    for _ in 0..2 {
        now += 3_000;
        let l = ctrl.effective_limit();
        ctrl.observe(large_win(now, rate_for(l), 80, l), true);
    }
    assert_eq!(ctrl.effective_limit(), 2);

    // Two 3s probe windows at 2 (485 MiB/s vs 320 = +51.6%) -> accept 2 -> probe 3.
    for _ in 0..2 {
        now += 3_000;
        let l = ctrl.effective_limit();
        ctrl.observe(large_win(now, rate_for(l), 70, l), true);
    }
    assert_eq!(ctrl.effective_limit(), 3);

    // Two 3s probe windows at 3 (540 MiB/s vs 485 = +11.3%) -> accept 3 -> probe 4.
    for _ in 0..2 {
        now += 3_000;
        let l = ctrl.effective_limit();
        ctrl.observe(large_win(now, rate_for(l), 60, l), true);
    }
    assert_eq!(ctrl.effective_limit(), 4);

    // Two 3s probe windows at 4 (545 MiB/s vs 540 = +0.926% < 5%) -> revert to 3 + 15s cooldown.
    for _ in 0..2 {
        now += 3_000;
        let l = ctrl.effective_limit();
        ctrl.observe(large_win(now, rate_for(l), 50, l), true);
    }
    assert_eq!(ctrl.effective_limit(), 3);
    assert_eq!(
        ctrl.events().last().unwrap().reason,
        AdaptiveReason::ProbeRevertedPlateau
    );

    // Within 15s cooldown (e.g. +14_999 ms): must NOT probe 4 again!
    let revert_ms = now;
    ctrl.observe(large_win(revert_ms + 14_999, 540, 50, 3), true);
    assert_eq!(ctrl.effective_limit(), 3);
    assert_eq!(
        ctrl.events().last().unwrap().reason,
        AdaptiveReason::CooldownActive
    );

    // Exactly at +15_000 ms cooldown boundary: probe 4 allowed again.
    ctrl.observe(large_win(revert_ms + 15_000, 540, 50, 3), true);
    assert_eq!(ctrl.effective_limit(), 4);
    assert_eq!(
        ctrl.events().last().unwrap().reason,
        AdaptiveReason::ProbeStarted
    );

    // Exact 5% gain threshold boundaries: 4.99% rejected, 5.00% accepted, 5.01% accepted.
    for (probe_bytes_per_sec, expect_accepted) in [
        (104_990u64, false), // 4.99% over 100_000 -> rejected
        (105_000u64, true),  // exact 5.00% -> accepted
        (105_010u64, true),  // 5.01% -> accepted
    ] {
        let mut c = PairController::new(
            ssd("a"),
            ssd("b"),
            CopyConcurrency::Auto,
            WorkloadClass::LargeFiles,
            50,
            16,
            0,
            None,
            cfg,
        );
        let mk = |t, bps, active| WindowObservation {
            now_ms: t,
            useful_bytes: bps * 3,
            completed_files: 3,
            duration_ms: 3_000,
            backlog: 40,
            active_copies: active,
            workload: WorkloadClass::LargeFiles,
            distorted: false,
            pressure_or_stall: false,
            avg_latency_ms: 5,
        };
        c.observe(mk(3_000, 100_000, 1), true);
        c.observe(mk(6_000, 100_000, 1), true);
        assert_eq!(c.effective_limit(), 2);
        c.observe(mk(9_000, probe_bytes_per_sec, 2), true);
        c.observe(mk(12_000, probe_bytes_per_sec, 2), true);
        if expect_accepted {
            assert!(
                c.events()
                    .iter()
                    .any(|e| e.reason == AdaptiveReason::ProbeAccepted)
            );
        } else {
            assert_eq!(c.effective_limit(), 1);
            assert_eq!(
                c.events().last().unwrap().reason,
                AdaptiveReason::ProbeRevertedPlateau
            );
        }
    }
}

/// Matrix rows 2 & 3:
/// Flat, falling, noisy/alternating rates prefer fewer workers; sudden slowdown,
/// stall or handle pressure backs off toward 1 and recovers only after stability.
#[test]
fn trace_matrix_noisy_falling_and_stall_backoff_then_recovery() {
    let cfg = AdaptiveConfig::default();

    // Alternating fast/slow noisy windows must never lock in a high limit from a burst.
    let mut noisy = PairController::new(
        ssd("s0"),
        ssd("s1"),
        CopyConcurrency::Auto,
        WorkloadClass::LargeFiles,
        100,
        16,
        0,
        None,
        cfg,
    );
    let mut t = 0;
    for rate in [800, 200, 900, 180, 850, 220] {
        t += 3_000;
        let l = noisy.effective_limit();
        noisy.observe(large_win(t, rate, 80, l), true);
    }
    assert_eq!(noisy.effective_limit(), 1);
    assert!(
        noisy
            .events()
            .iter()
            .any(|e| e.reason == AdaptiveReason::WindowDiscardedDistorted)
    );

    // Reach limit 3, then hit sustained drop -> backs off to 2, then stall/pressure -> 1, then recover.
    let mut ctrl = PairController::new(
        ssd("n0"),
        ssd("n1"),
        CopyConcurrency::Auto,
        WorkloadClass::LargeFiles,
        200,
        16,
        0,
        None,
        cfg,
    );
    let mut now = 0;
    for r in [200, 200, 320, 320, 420, 420] {
        now += 3_000;
        let l = ctrl.effective_limit();
        ctrl.observe(large_win(now, r, 100, l), true);
    }
    // Now probing 4 after accepting 3; inject stall/handle pressure immediately!
    assert_eq!(ctrl.effective_limit(), 4);
    now += 3_000;
    ctrl.observe(
        WindowObservation {
            pressure_or_stall: true,
            ..large_win(now, 10, 100, 4)
        },
        true,
    );
    assert_eq!(ctrl.effective_limit(), 2);
    assert_eq!(
        ctrl.events().last().unwrap().reason,
        AdaptiveReason::BackoffPressureOrStall
    );

    // Second pressure event drops all the way to 1!
    now += 3_000;
    ctrl.observe(
        WindowObservation {
            pressure_or_stall: true,
            ..large_win(now, 0, 100, 2)
        },
        true,
    );
    assert_eq!(ctrl.effective_limit(), 1);

    // During cooldown after stall, stable windows establish baseline at 1 but do NOT probe yet.
    now += 3_000;
    ctrl.observe(large_win(now, 250, 100, 1), true);
    now += 3_000;
    ctrl.observe(large_win(now, 250, 100, 1), true);
    assert_eq!(ctrl.effective_limit(), 1);

    // Once cooldown expires (+15s from last stall), stable demand resumes exploration.
    now += 15_000;
    ctrl.observe(large_win(now, 250, 100, 1), true);
    assert_eq!(ctrl.effective_limit(), 2);
    assert_eq!(
        ctrl.events().last().unwrap().reason,
        AdaptiveReason::ProbeStarted
    );
}

/// Matrix rows 4 & 5:
/// Empty/single-file/zero-byte/draining queue produce no div-by-zero or cache entry;
/// mixed workloads, cache bursts, pause/resume and retries discard distorted windows
/// and use files/s for TinyFiles.
#[test]
fn trace_matrix_edge_jobs_mixed_workloads_and_distorted_windows() {
    let cfg = AdaptiveConfig::default();

    // Single-file & empty plans never wait and never emit a cacheable hint.
    for planned in [0usize, 1usize] {
        let single = PairController::new(
            ssd("a"),
            ssd("b"),
            CopyConcurrency::Auto,
            WorkloadClass::LargeFiles,
            planned,
            16,
            0,
            None,
            cfg,
        );
        assert_eq!(single.effective_limit(), 1);
        assert_eq!(single.events()[0].reason, AdaptiveReason::SingleFileNoWait);
        assert!(single.export_hint("m1", true, false, 1000).is_none());
    }

    // Zero-duration & zero-byte observations never divide by zero.
    let mut ctrl = PairController::new(
        ssd("a"),
        ssd("b"),
        CopyConcurrency::Auto,
        WorkloadClass::TinyFiles,
        100,
        16,
        0,
        None,
        cfg,
    );
    ctrl.observe(
        WindowObservation {
            now_ms: 3_000,
            useful_bytes: 0,
            completed_files: 0,
            duration_ms: 0,
            backlog: 100,
            active_copies: 1,
            workload: WorkloadClass::TinyFiles,
            distorted: false,
            pressure_or_stall: false,
            avg_latency_ms: 0,
        },
        true,
    );
    assert_eq!(ctrl.effective_limit(), 1);

    // TinyFiles uses files/s (even with zero-byte files!).
    let tiny = |t, files| WindowObservation {
        now_ms: t,
        useful_bytes: 0,
        completed_files: files,
        duration_ms: 3_000,
        backlog: 90,
        active_copies: 1,
        workload: WorkloadClass::TinyFiles,
        distorted: false,
        pressure_or_stall: false,
        avg_latency_ms: 2,
    };
    ctrl.observe(tiny(6_000, 300), true);
    ctrl.observe(tiny(9_000, 300), true);
    assert_eq!(ctrl.effective_limit(), 2); // baseline 100 files/s -> probe 2

    // Distorted window (retry / pause / cache burst) during probe reverts safely to baseline 1!
    ctrl.observe(
        WindowObservation {
            distorted: true,
            ..tiny(12_000, 900)
        },
        true,
    );
    assert_eq!(ctrl.effective_limit(), 1);
    assert_eq!(
        ctrl.events().last().unwrap().reason,
        AdaptiveReason::WindowDiscardedDistorted
    );

    // Workload transition (TinyFiles -> LargeFiles) resets windows so unlike workloads never mix.
    ctrl.observe(large_win(15_000, 300, 80, 1), true);
    assert_eq!(ctrl.workload(), WorkloadClass::LargeFiles);
    assert_eq!(
        ctrl.events().last().unwrap().reason,
        AdaptiveReason::WorkloadChanged
    );

    // Draining queue (backlog < limit) discards probe safely.
    ctrl.observe(large_win(18_000, 300, 50, 1), true);
    ctrl.observe(large_win(21_000, 300, 50, 1), true);
    assert_eq!(ctrl.effective_limit(), 2);
    ctrl.observe(large_win(24_000, 450, 1, 1), true); // backlog=1 < limit=2 -> draining!
    assert_eq!(ctrl.effective_limit(), 1);
    assert_eq!(
        ctrl.events().last().unwrap().reason,
        AdaptiveReason::DrainingQueue
    );
}

/// Matrix rows 6, 7 & 8:
/// Shared-endpoint probe serialization, HDD/Unknown conservative capping,
/// manual mode never polluting Auto cache, and persisted hint validation across
/// repeat runs, device swaps, host changes, TTL expiry and corrupt JSON.
#[test]
fn trace_matrix_shared_endpoints_manual_isolation_and_hint_cache_validation() {
    let cfg = AdaptiveConfig::default();

    // HDD and Unknown devices stay capped at 1 in Auto!
    let hdd_ctrl = PairController::new(
        ssd("nvme0"),
        hdd("usb_hdd"),
        CopyConcurrency::Auto,
        WorkloadClass::LargeFiles,
        100,
        16,
        0,
        None,
        cfg,
    );
    assert_eq!(hdd_ctrl.effective_limit(), 1);
    assert_eq!(
        hdd_ctrl.events()[0].reason,
        AdaptiveReason::DeviceClassCapped
    );
    assert!(hdd_ctrl.export_hint("m1", true, false, 1000).is_none());

    let unk_ctrl = PairController::new(
        unknown(),
        ssd("nvme1"),
        CopyConcurrency::Auto,
        WorkloadClass::LargeFiles,
        100,
        16,
        0,
        None,
        cfg,
    );
    assert_eq!(unk_ctrl.effective_limit(), 1);
    assert!(unk_ctrl.export_hint("m1", true, false, 1000).is_none());

    // Coordinator serializes probes sharing an endpoint (p1: d0->d1, p2: d0->d2 share d0!).
    let budget = DeviceBudget::new(1, ResourceLimits::default());
    let mut coord = AdaptiveCoordinator::new();
    let p1 = DirectedPair {
        source: DeviceId::Resolved("d0".into()),
        dest: DeviceId::Resolved("d1".into()),
    };
    let p2 = DirectedPair {
        source: DeviceId::Resolved("d0".into()),
        dest: DeviceId::Resolved("d2".into()),
    };
    coord.register(
        PairController::new(
            ssd("d0"),
            ssd("d1"),
            CopyConcurrency::Auto,
            WorkloadClass::LargeFiles,
            100,
            16,
            0,
            None,
            cfg,
        ),
        Some(&budget),
    );
    coord.register(
        PairController::new(
            ssd("d0"),
            ssd("d2"),
            CopyConcurrency::Auto,
            WorkloadClass::LargeFiles,
            100,
            16,
            0,
            None,
            cfg,
        ),
        Some(&budget),
    );
    // p1 establishes baseline and starts probing 2.
    coord.observe(&p1, large_win(3_000, 200, 80, 1), Some(&budget));
    coord.observe(&p1, large_win(6_000, 200, 80, 1), Some(&budget));
    assert_eq!(coord.controller(&p1).unwrap().effective_limit(), 2);
    assert!(coord.controller(&p1).unwrap().is_probing());
    assert_eq!(budget.device_limit(&DeviceId::Resolved("d0".into())), 2);

    // While p1 is probing d0, p2 establishes baseline on d0->d2 -> probe MUST be deferred!
    coord.observe(&p2, large_win(3_000, 200, 80, 1), Some(&budget));
    coord.observe(&p2, large_win(6_000, 200, 80, 1), Some(&budget));
    assert_eq!(coord.controller(&p2).unwrap().effective_limit(), 1);
    assert_eq!(
        coord
            .controller(&p2)
            .unwrap()
            .events()
            .last()
            .unwrap()
            .reason,
        AdaptiveReason::ProbeDeferredSharedEndpoint
    );

    // Manual fixed mode bypasses learning and NEVER exports a cache hint.
    let mut manual = PairController::new(
        ssd("d0"),
        ssd("d1"),
        CopyConcurrency::Fixed(NonZeroUsize::new(4).unwrap()),
        WorkloadClass::LargeFiles,
        100,
        16,
        0,
        None,
        cfg,
    );
    assert_eq!(manual.effective_limit(), 4);
    manual.observe(large_win(3_000, 500, 80, 4), true);
    manual.observe(large_win(6_000, 500, 80, 4), true);
    assert!(manual.export_hint("host-a", true, false, 10_000).is_none());

    // Persisted hint store: train from successful Auto run only; cancelled/failed never train.
    let tmp = tempfile::tempdir().unwrap();
    let store = AdaptiveHintStore::open(tmp.path()).unwrap();
    let mut run1 = PairController::new(
        ssd("nvme0"),
        ssd("nvme1"),
        CopyConcurrency::Auto,
        WorkloadClass::LargeFiles,
        100,
        16,
        0,
        None,
        cfg,
    );
    run1.observe(large_win(3_000, 300, 80, 1), true);
    run1.observe(large_win(6_000, 300, 80, 1), true);
    run1.observe(large_win(9_000, 480, 70, 2), true);
    run1.observe(large_win(12_000, 480, 70, 2), true);
    // Cancelled or failed run must NEVER export hint.
    assert!(run1.export_hint("host-a", false, false, 10_000).is_none());
    assert!(run1.export_hint("host-a", true, true, 10_000).is_none());
    let (key, hint) = run1.export_hint("host-a", true, false, 10_000).unwrap();
    assert_eq!(hint.limit, 2);
    store.save_hint(key.clone(), hint).unwrap();

    // Matching machine + endpoints + workload + version + fresh TTL -> reuses proven limit 2!
    let loaded = store
        .load_hint(
            &key,
            10_000 + DEFAULT_CACHE_TTL_SECS,
            DEFAULT_CACHE_TTL_SECS,
            8,
        )
        .expect("exact TTL boundary is still valid");
    assert_eq!(loaded.limit, 2);
    let run2 = PairController::new(
        ssd("nvme0"),
        ssd("nvme1"),
        CopyConcurrency::Auto,
        WorkloadClass::LargeFiles,
        100,
        16,
        0,
        Some(loaded),
        cfg,
    );
    assert_eq!(run2.effective_limit(), 2);
    assert_eq!(run2.events()[0].reason, AdaptiveReason::CachedHintApplied);

    // 1 second past TTL -> expired!
    assert!(
        store
            .load_hint(
                &key,
                10_000 + DEFAULT_CACHE_TTL_SECS + 1,
                DEFAULT_CACHE_TTL_SECS,
                8
            )
            .is_none()
    );

    // Different host (copied portable .usrdata), swapped device, different workload or version -> miss!
    let other_host = HintKey {
        machine_id: "host-b".into(),
        ..key.clone()
    };
    let swapped_dev = HintKey {
        dest: "usb_swapped".into(),
        ..key.clone()
    };
    let other_ver = HintKey {
        controller_version: ADAPTIVE_CONTROLLER_VERSION + 1,
        ..key.clone()
    };
    for bad in [&other_host, &swapped_dev, &other_ver] {
        assert!(
            store
                .load_hint(bad, 10_000, DEFAULT_CACHE_TTL_SECS, 8)
                .is_none()
        );
    }

    // Out-of-range cached hint rejected gracefully at controller init.
    let bad_hint = CachedHint {
        limit: 99,
        baseline_rate: 500.0,
        saved_at_unix_s: 10_000,
    };
    let run_bad = PairController::new(
        ssd("nvme0"),
        ssd("nvme1"),
        CopyConcurrency::Auto,
        WorkloadClass::LargeFiles,
        100,
        16,
        0,
        Some(bad_hint),
        cfg,
    );
    assert_eq!(run_bad.effective_limit(), 1);
    assert_eq!(
        run_bad.events()[0].reason,
        AdaptiveReason::CachedHintRejected
    );

    // Corrupt JSON on disk never crashes and falls back cleanly to None.
    fs::write(tmp.path().join("adaptive-hints.json"), "{corrupt").unwrap();
    assert!(
        store
            .load_hint(&key, 10_000, DEFAULT_CACHE_TTL_SECS, 8)
            .is_none()
    );
}
