use std::{num::NonZeroUsize, path::Path, sync::Arc, thread, time::Duration};

use cleansync_api::{
    AdmissionEvent, COPY_BUFFER_RESERVATION_BYTES, CancellationToken, CopyConcurrency,
    DeviceBudget, DeviceClass, DeviceId, EndpointResolver, ErrorCode, MAX_FIXED_COPY_CONCURRENCY,
    OsEndpointResolver, ResourceLimits, resolve_copy_concurrency, validate_copy_concurrency,
};

#[test]
fn copy_concurrency_override_precedence_and_bounds_are_enforced() {
    let f2 = CopyConcurrency::Fixed(NonZeroUsize::new(2).unwrap());
    let f4 = CopyConcurrency::Fixed(NonZeroUsize::new(4).unwrap());
    let f8 = CopyConcurrency::Fixed(NonZeroUsize::new(8).unwrap());
    assert_eq!(
        resolve_copy_concurrency(Some(f8), Some(f4), CopyConcurrency::Auto).unwrap(),
        f8
    );
    assert_eq!(resolve_copy_concurrency(None, Some(f4), f2).unwrap(), f4);
    assert_eq!(
        resolve_copy_concurrency(None, None, CopyConcurrency::Auto).unwrap(),
        CopyConcurrency::Auto
    );
    let max_ok = CopyConcurrency::Fixed(NonZeroUsize::new(MAX_FIXED_COPY_CONCURRENCY).unwrap());
    assert!(validate_copy_concurrency(max_ok).is_ok());
    let too_high =
        CopyConcurrency::Fixed(NonZeroUsize::new(MAX_FIXED_COPY_CONCURRENCY + 1).unwrap());
    assert_eq!(
        validate_copy_concurrency(too_high).unwrap_err().code,
        ErrorCode::InvalidArguments
    );
}

#[test]
fn shared_device_charges_once_opposite_directions_never_deadlock_and_decreases_gate_new_work() {
    let d1 = DeviceId::Resolved("nvme0".into());
    let d2 = DeviceId::Resolved("nvme1".into());
    let budget = DeviceBudget::new(
        2,
        ResourceLimits {
            max_global_workers: 4,
            max_open_files: 16,
            max_buffer_bytes: 8 * COPY_BUFFER_RESERVATION_BYTES,
        },
    );

    // 1. Same-device transfer charges ONCE, so limit=1 still admits 1 same-device copy!
    budget.set_device_limit(d1.clone(), 1);
    let p_same = budget
        .try_acquire(d1.clone(), d1.clone(), 2, COPY_BUFFER_RESERVATION_BYTES)
        .expect("same device should only charge 1 slot");
    assert_eq!(budget.active_count(&d1), 1);
    assert!(
        budget
            .try_acquire(d1.clone(), d1.clone(), 2, COPY_BUFFER_RESERVATION_BYTES)
            .is_none()
    );
    drop(p_same);
    assert_eq!(budget.active_count(&d1), 0);

    // 2. Limit decrease lets existing work finish while blocking new admissions until active < limit.
    budget.set_device_limit(d1.clone(), 3);
    budget.set_device_limit(d2.clone(), 3);
    let a = budget
        .try_acquire(d1.clone(), d2.clone(), 2, COPY_BUFFER_RESERVATION_BYTES)
        .unwrap();
    let b = budget
        .try_acquire(d1.clone(), d2.clone(), 2, COPY_BUFFER_RESERVATION_BYTES)
        .unwrap();
    budget.set_device_limit(d1.clone(), 1);
    assert!(
        budget
            .try_acquire(d1.clone(), d2.clone(), 2, COPY_BUFFER_RESERVATION_BYTES)
            .is_none()
    );
    drop(a); // Still 1 active == limit 1 -> still blocked!
    assert!(
        budget
            .try_acquire(d1.clone(), d2.clone(), 2, COPY_BUFFER_RESERVATION_BYTES)
            .is_none()
    );
    drop(b); // Now 0 active -> admitted!
    let c = budget
        .try_acquire(d1.clone(), d2.clone(), 2, COPY_BUFFER_RESERVATION_BYTES)
        .unwrap();
    drop(c);

    // 3. Opposite directions (d1->d2 and d2->d1) across concurrent threads never deadlock!
    budget.set_device_limit(d1.clone(), 2);
    budget.set_device_limit(d2.clone(), 2);
    let cancel = CancellationToken::default();
    thread::scope(|scope| {
        for i in 0..8 {
            let b = Arc::clone(&budget);
            let (s, d) = if i % 2 == 0 {
                (d1.clone(), d2.clone())
            } else {
                (d2.clone(), d1.clone())
            };
            let c = cancel.clone();
            scope.spawn(move || {
                let _permit = b
                    .acquire(s, d, 2, COPY_BUFFER_RESERVATION_BYTES, &c)
                    .unwrap();
                thread::sleep(Duration::from_millis(5));
            });
        }
    });
    assert_eq!(budget.global_active(), 0);
    assert_eq!(budget.active_count(&d1), 0);
    assert_eq!(budget.active_count(&d2), 0);

    // Assert every logged admission respected per-device and global ceilings!
    for ev in budget.events() {
        if let AdmissionEvent::Admitted {
            source_active,
            dest_active,
            global_active,
            ..
        } = ev
        {
            assert!(global_active <= 4);
            assert!(source_active <= 3 && dest_active <= 3);
        }
    }
}

#[test]
fn endpoint_resolver_groups_unc_shares_and_shares_conservative_unknown_budget() {
    let resolver = OsEndpointResolver;
    let unc1 = resolver.resolve(Path::new(r"\\FileServer\Backup\Projects"));
    let unc2 = resolver.resolve(Path::new(r"\\fileserver\backup\Docs"));
    assert_eq!(unc1.class, DeviceClass::NetworkShare);
    assert_eq!(unc1.id, unc2.id);

    // Unknown endpoints share DeviceId::UnknownShared with conservative budget.
    let budget = DeviceBudget::new(1, ResourceLimits::default());
    let u = DeviceId::UnknownShared;
    let p = budget
        .try_acquire(u.clone(), u.clone(), 2, COPY_BUFFER_RESERVATION_BYTES)
        .unwrap();
    assert!(
        budget
            .try_acquire(u.clone(), u.clone(), 2, COPY_BUFFER_RESERVATION_BYTES)
            .is_none()
    );
    drop(p);
    assert_eq!(budget.active_count(&u), 0);

    // Global open-file ceiling blocks excess admissions even when device slots are free.
    let tight = DeviceBudget::new(
        8,
        ResourceLimits {
            max_global_workers: 8,
            max_open_files: 3,
            max_buffer_bytes: 10 * COPY_BUFFER_RESERVATION_BYTES,
        },
    );
    let x = DeviceId::Resolved("x".into());
    let y = DeviceId::Resolved("y".into());
    let p1 = tight
        .try_acquire(x.clone(), y.clone(), 2, COPY_BUFFER_RESERVATION_BYTES)
        .unwrap();
    assert!(
        tight
            .try_acquire(x, y, 2, COPY_BUFFER_RESERVATION_BYTES)
            .is_none()
    );
    drop(p1);
    assert_eq!(tight.global_active(), 0);
}
