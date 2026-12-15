// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================
//! Runtime construction tests for legal lifecycle typestate combinations.

use std::io;

use qubit_dcl::FinalizationOutcome;
use qubit_dcl::LifecycleDclExecutor;
use qubit_dcl::LifecycleOutcome;
use qubit_dcl::double_checked::LifecycleCommitBuilder;
use qubit_dcl::double_checked::LifecyclePrepareBuilder;
use qubit_dcl::double_checked::LifecycleReadyBuilder;
use qubit_dcl::double_checked::LifecycleRollbackBuilder;

struct NonDebug;

/// Verifies the complete prepare/commit/rollback combination builds and runs.
#[test]
fn test_builder_full_lifecycle_combination() {
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<u32, io::Error>(1))
        .commit(|_| Ok::<(), io::Error>(()))
        .rollback(|_, _| Ok::<(), io::Error>(()))
        .build();

    let outcome = executor.run(&std::sync::Mutex::new(()), || Ok::<u32, io::Error>(7));

    assert!(matches!(
        outcome,
        LifecycleOutcome::TaskSucceeded {
            value: 7,
            commit: FinalizationOutcome::Succeeded,
        }
    ));
}

/// Verifies a lifecycle with commit but no rollback builds and reports its
/// explicit no-rollback path.
#[test]
fn test_builder_commit_without_rollback_combination() {
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<u32, io::Error>(1))
        .commit(|_| Ok::<(), io::Error>(()))
        .no_rollback()
        .build();

    let outcome = executor.run(&std::sync::Mutex::new(()), || Err::<(), _>(io::Error::other("task")));

    assert!(matches!(
        outcome,
        LifecycleOutcome::TaskFailed {
            rollback: FinalizationOutcome::NotRequired,
            ..
        }
    ));
}

/// Verifies a lifecycle with rollback but no commit builds and reports its
/// explicit no-commit path.
#[test]
fn test_builder_rollback_without_commit_combination() {
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<u32, io::Error>(1))
        .no_commit()
        .rollback(|_, _| Ok::<(), io::Error>(()))
        .build();

    let outcome = executor.run(&std::sync::Mutex::new(()), || Ok::<u32, io::Error>(7));

    assert!(matches!(
        outcome,
        LifecycleOutcome::TaskSucceeded {
            value: 7,
            commit: FinalizationOutcome::NotRequired,
        }
    ));
}

#[test]
fn test_public_executor_and_builder_debug_without_generic_debug_bounds() {
    let _ = format!("{:?}", qubit_dcl::DclExecutor::new(|| true));
    let _ = format!("{:?}", LifecycleDclExecutor::builder());
    let _ = format!("{:?}", LifecycleDclExecutor::builder().when(|| true));
    let prepare: LifecyclePrepareBuilder<NonDebug, NonDebug> =
        LifecycleDclExecutor::builder().when(|| true).prepare(|| Ok(NonDebug));
    let _ = format!("{prepare:?}");
    let commit: LifecycleCommitBuilder<NonDebug, NonDebug> = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<NonDebug, NonDebug>(NonDebug))
        .commit(|_| Ok::<(), NonDebug>(()));
    let _ = format!("{commit:?}");
    let rollback: LifecycleRollbackBuilder<NonDebug, NonDebug> = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<NonDebug, NonDebug>(NonDebug))
        .no_commit();
    let _ = format!("{rollback:?}");
    let ready: LifecycleReadyBuilder<NonDebug, NonDebug> = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<NonDebug, NonDebug>(NonDebug))
        .no_commit()
        .rollback(|_, _| Ok::<(), NonDebug>(()));
    let ready_debug = format!("{ready:?}");
    assert!(ready_debug.contains("has_commit: false"));
    assert!(ready_debug.contains("has_rollback: true"));
    let commit_ready = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<NonDebug, NonDebug>(NonDebug))
        .commit(|_| Ok::<(), NonDebug>(()))
        .no_rollback();
    let commit_ready_debug = format!("{commit_ready:?}");
    assert!(commit_ready_debug.contains("has_commit: true"));
    assert!(commit_ready_debug.contains("has_rollback: false"));

    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<NonDebug, NonDebug>(NonDebug))
        .no_commit()
        .rollback(|_, _| Ok::<(), NonDebug>(()))
        .build();
    let debug = format!("{executor:?}");
    assert!(debug.contains("has_commit: false"));
    assert!(debug.contains("has_rollback: true"));
    let with_commit = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<NonDebug, NonDebug>(NonDebug))
        .commit(|_| Ok::<(), NonDebug>(()))
        .no_rollback()
        .build();
    let debug = format!("{with_commit:?}");
    assert!(debug.contains("has_commit: true"));
    assert!(debug.contains("has_rollback: false"));
}
