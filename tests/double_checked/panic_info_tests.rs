// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================
//! Tests for captured panic metadata.

use std::panic::AssertUnwindSafe;
use std::panic::catch_unwind;
use std::panic::panic_any;
use std::sync::Mutex;

use qubit_dcl::DclExecutor;
use qubit_dcl::PanicPhase;

/// Panic payload whose destructor panics to verify captured metadata disposal.
struct PanicOnDrop;

impl Drop for PanicOnDrop {
    /// Raises the payload destructor panic used by the regression test.
    fn drop(&mut self) {
        panic!("panic payload drop");
    }
}

/// Verifies a string payload remains inspectable and recoverable by value.
#[test]
fn test_panic_info_preserves_string_payload() {
    let executor = DclExecutor::new(|| true);
    let panic = executor
        .run_catching(&Mutex::new(()), || -> Result<(), std::io::Error> {
            panic_any(String::from("owned panic"))
        })
        .unwrap_err();
    assert_eq!(panic.phase(), PanicPhase::Task);
    assert_eq!(panic.message(), Some("owned panic"));
    assert_eq!(
        panic.payload().downcast_ref::<String>().map(String::as_str),
        Some("owned panic")
    );

    let payload = panic.into_payload();
    let message = payload
        .downcast::<String>()
        .expect("payload should remain an owned String");
    assert_eq!(*message, "owned panic");
}

/// Verifies unknown payloads are retained without fabricating a message.
#[test]
fn test_panic_info_preserves_non_string_payload_without_message() {
    let executor = DclExecutor::new(|| true);
    let panic = executor
        .run_catching(&Mutex::new(()), || -> Result<(), std::io::Error> { panic_any(123_u32) })
        .unwrap_err();
    assert_eq!(panic.message(), None);
    assert_eq!(panic.payload().downcast_ref::<u32>(), Some(&123));
    assert!(format!("{panic:?}").contains("PanicInfo"));
}

/// Verifies dropping captured panic metadata does not re-propagate a payload
/// destructor panic.
#[test]
fn test_panic_info_drop_discards_panicking_payload() {
    let executor = DclExecutor::new(|| true);

    let drop_result = catch_unwind(AssertUnwindSafe(|| {
        let panic = executor
            .run_catching(&Mutex::new(()), || -> Result<(), std::io::Error> {
                panic_any(PanicOnDrop)
            })
            .unwrap_err();
        assert_eq!(panic.phase(), PanicPhase::Task);
        drop(panic);
    }));

    assert!(drop_result.is_ok(), "dropping captured panic metadata must not panic");
}

#[test]
fn test_panic_info_resume_unwind_preserves_payload_types() {
    for (payload, is_string) in [("static panic", false), ("owned panic", true)] {
        let info = DclExecutor::new(|| true)
            .run_catching(&Mutex::new(()), || -> Result<(), std::io::Error> {
                if is_string {
                    panic_any(payload.to_owned())
                } else {
                    panic_any(payload)
                }
            })
            .unwrap_err();
        let resumed = catch_unwind(AssertUnwindSafe(|| info.resume_unwind())).unwrap_err();
        if is_string {
            assert_eq!(resumed.downcast_ref::<String>().map(String::as_str), Some(payload));
        } else {
            assert_eq!(resumed.downcast_ref::<&str>(), Some(&payload));
        }
    }
    let info = DclExecutor::new(|| true)
        .run_catching(&Mutex::new(()), || -> Result<(), std::io::Error> { panic_any(31_u32) })
        .unwrap_err();
    let resumed = catch_unwind(AssertUnwindSafe(|| info.resume_unwind())).unwrap_err();
    assert_eq!(resumed.downcast_ref::<u32>(), Some(&31));
}
