// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================
//! Tests for the lifecycle-aware DCL executor.

use std::error::Error;
use std::fmt;
use std::io;
use std::panic::AssertUnwindSafe;
use std::panic::catch_unwind;
use std::sync::Arc;
use std::sync::Barrier;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;

use qubit_dcl::CapturedFinalizationOutcome;
use qubit_dcl::CapturedLifecycleOutcome;
use qubit_dcl::FinalizationOutcome;
use qubit_dcl::LifecycleDclExecutor;
use qubit_dcl::LifecycleOutcome;
use qubit_dcl::PanicPhase;
use qubit_dcl::RollbackCause;

use crate::support::NoopLock;
use crate::support::PanicOnDrop;
use crate::support::PanickingReleaseLock;
use crate::support::run_test_in_subprocess;

/// Rollback error whose destructor panics to exercise panic-priority handling.
#[derive(Debug)]
struct PanicOnDropRollbackError;

impl fmt::Display for PanicOnDropRollbackError {
    /// Formats the error for the standard error trait.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("secondary rollback error")
    }
}

impl Error for PanicOnDropRollbackError {}

impl Drop for PanicOnDropRollbackError {
    /// Panics to simulate an error whose destructor is not unwind-safe.
    fn drop(&mut self) {
        panic!("secondary rollback error drop panic");
    }
}

#[derive(Debug)]
struct PanicOnDropError;
impl fmt::Display for PanicOnDropError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("panicking drop error")
    }
}
impl Error for PanicOnDropError {}
impl Drop for PanicOnDropError {
    fn drop(&mut self) {
        panic!("task error drop panic");
    }
}

/// Token destructor behavior used by the generic coverage matrix.
#[derive(Clone, Copy)]
enum CoverageTokenDrop {
    /// Drops normally.
    Quiet,
    /// Panics with a string payload.
    Panic,
    /// Panics with a payload whose destructor also panics.
    PanickingPayload,
}

/// Token used to exercise lifecycle branches through one generic
/// monomorphization.
struct CoverageToken {
    /// Behavior selected for this token's destructor.
    drop_behavior: CoverageTokenDrop,
}

impl CoverageToken {
    /// Creates a token that drops normally.
    fn quiet() -> Self {
        Self {
            drop_behavior: CoverageTokenDrop::Quiet,
        }
    }

    /// Creates a token that panics normally while being dropped.
    fn panicking() -> Self {
        Self {
            drop_behavior: CoverageTokenDrop::Panic,
        }
    }

    /// Creates a token whose panic payload also panics while being dropped.
    fn panicking_payload() -> Self {
        Self {
            drop_behavior: CoverageTokenDrop::PanickingPayload,
        }
    }
}

impl Drop for CoverageToken {
    /// Applies the configured destructor behavior.
    fn drop(&mut self) {
        match self.drop_behavior {
            CoverageTokenDrop::Quiet => {}
            CoverageTokenDrop::Panic => panic!("coverage token drop panic"),
            CoverageTokenDrop::PanickingPayload => std::panic::panic_any(PanicOnDrop),
        }
    }
}

/// Common task signature used to merge lifecycle generic coverage.
type CoverageTask = fn(&mut CoverageToken) -> Result<u32, io::Error>;

/// Produces a normal token for the generic coverage matrix.
fn prepare_quiet_coverage_token() -> Result<CoverageToken, io::Error> {
    Ok(CoverageToken::quiet())
}

/// Produces a token with a normally panicking destructor.
fn prepare_panicking_coverage_token() -> Result<CoverageToken, io::Error> {
    Ok(CoverageToken::panicking())
}

/// Produces a token with a destructor that panics with a panicking payload.
fn prepare_panicking_payload_coverage_token() -> Result<CoverageToken, io::Error> {
    Ok(CoverageToken::panicking_payload())
}

/// Returns a prepare error for the generic coverage matrix.
fn fail_coverage_prepare() -> Result<CoverageToken, io::Error> {
    Err(io::Error::other("coverage prepare failed"))
}

/// Panics during prepare for the generic coverage matrix.
fn panic_coverage_prepare() -> Result<CoverageToken, io::Error> {
    panic!("coverage prepare panic")
}

/// Completes successfully for the generic coverage matrix.
fn successful_coverage_task(_token: &mut CoverageToken) -> Result<u32, io::Error> {
    Ok(42)
}

/// Returns an error for the generic coverage matrix.
fn failing_coverage_task(_token: &mut CoverageToken) -> Result<u32, io::Error> {
    Err(io::Error::other("coverage task failed"))
}

/// Panics for the generic coverage matrix.
fn panicking_coverage_task(_token: &mut CoverageToken) -> Result<u32, io::Error> {
    panic!("coverage task panic")
}

/// Verifies a propagating matrix invocation resumes its original task panic.
fn assert_original_coverage_task_panic(executor: &LifecycleDclExecutor<CoverageToken, io::Error>, lock: &NoopLock) {
    let task = panicking_coverage_task as CoverageTask;
    let panic_result = catch_unwind(AssertUnwindSafe(|| {
        let _: LifecycleOutcome<u32, io::Error, io::Error> = executor.run_with_token(lock, task);
    }));

    let payload = panic_result.expect_err("coverage task panic should resume");
    assert_eq!(payload.downcast_ref::<&str>(), Some(&"coverage task panic"));
}

/// Exercises every captured lifecycle branch through one generic
/// monomorphization.
#[test]
fn test_run_catching_covers_all_branches_with_one_task_type() {
    let lock = NoopLock;
    let successful_task = successful_coverage_task as CoverageTask;
    let failing_task = failing_coverage_task as CoverageTask;
    let panicking_task = panicking_coverage_task as CoverageTask;

    let initial_false = LifecycleDclExecutor::builder()
        .when(|| false)
        .prepare(prepare_quiet_coverage_token)
        .no_commit()
        .rollback(|_, _| Ok::<(), io::Error>(()))
        .build();
    assert!(matches!(
        initial_false.run_with_token_catching(&lock, successful_task),
        CapturedLifecycleOutcome::InitialConditionNotMet
    ));

    let initial_panic = LifecycleDclExecutor::builder()
        .when(|| panic!("coverage initial panic"))
        .prepare(prepare_quiet_coverage_token)
        .no_commit()
        .rollback(|_, _| Ok::<(), io::Error>(()))
        .build();
    assert!(matches!(
        initial_panic.run_with_token_catching(&lock, successful_task),
        CapturedLifecycleOutcome::InitialConditionCheckPanicked(panic)
            if panic.phase() == PanicPhase::InitialConditionCheck
    ));

    let prepare_error = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(fail_coverage_prepare)
        .no_commit()
        .rollback(|_, _| Ok::<(), io::Error>(()))
        .build();
    assert!(matches!(
        prepare_error.run_with_token_catching(&lock, successful_task),
        CapturedLifecycleOutcome::PrepareFailed(error)
            if error.to_string() == "coverage prepare failed"
    ));

    let prepare_panic = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(panic_coverage_prepare)
        .no_commit()
        .rollback(|_, _| Ok::<(), io::Error>(()))
        .build();
    assert!(matches!(
        prepare_panic.run_with_token_catching(&lock, successful_task),
        CapturedLifecycleOutcome::PreparePanicked(panic)
            if panic.phase() == PanicPhase::Prepare
    ));

    let checks = Arc::new(AtomicUsize::new(0));
    let second_false = LifecycleDclExecutor::builder()
        .when({
            let checks = Arc::clone(&checks);
            move || checks.fetch_add(1, Ordering::Relaxed) == 0
        })
        .prepare(prepare_quiet_coverage_token)
        .no_commit()
        .rollback(|_, _| Ok::<(), io::Error>(()))
        .build();
    assert!(matches!(
        second_false.run_with_token_catching(&lock, successful_task),
        CapturedLifecycleOutcome::SecondConditionNotMet {
            rollback: CapturedFinalizationOutcome::Succeeded,
        }
    ));

    let task_paths = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(prepare_quiet_coverage_token)
        .no_commit()
        .rollback(|_, _| Ok::<(), io::Error>(()))
        .build();
    assert!(matches!(
        task_paths.run_with_token_catching(&lock, successful_task),
        CapturedLifecycleOutcome::TaskSucceeded {
            value: 42,
            commit: CapturedFinalizationOutcome::NotRequired,
        }
    ));
    assert!(matches!(
        task_paths.run_with_token_catching(&lock, failing_task),
        CapturedLifecycleOutcome::TaskFailed {
            error,
            rollback: CapturedFinalizationOutcome::Succeeded,
        } if error.to_string() == "coverage task failed"
    ));
    assert!(matches!(
        task_paths.run_with_token_catching(&lock, panicking_task),
        CapturedLifecycleOutcome::ExecutionPanicked {
            panic,
            rollback: CapturedFinalizationOutcome::Succeeded,
        } if panic.phase() == PanicPhase::Task
    ));

    let successful_commit = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(prepare_quiet_coverage_token)
        .commit(|_| Ok::<(), io::Error>(()))
        .no_rollback()
        .build();
    assert!(matches!(
        successful_commit.run_with_token_catching(&lock, successful_task),
        CapturedLifecycleOutcome::TaskSucceeded {
            value: 42,
            commit: CapturedFinalizationOutcome::Succeeded,
        }
    ));

    let failing_commit = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(prepare_quiet_coverage_token)
        .commit(|_| Err::<(), _>(io::Error::other("coverage commit failed")))
        .no_rollback()
        .build();
    assert!(matches!(
        failing_commit.run_with_token_catching(&lock, successful_task),
        CapturedLifecycleOutcome::TaskSucceeded {
            value: 42,
            commit: CapturedFinalizationOutcome::Failed(error),
        } if error.to_string() == "coverage commit failed"
    ));

    let panicking_commit = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(prepare_quiet_coverage_token)
        .commit(|_| -> Result<(), io::Error> { panic!("coverage commit panic") })
        .no_rollback()
        .build();
    assert!(matches!(
        panicking_commit.run_with_token_catching(&lock, successful_task),
        CapturedLifecycleOutcome::TaskSucceeded {
            value: 42,
            commit: CapturedFinalizationOutcome::Panicked(panic),
        } if panic.phase() == PanicPhase::Commit
    ));

    let failing_rollback = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(prepare_quiet_coverage_token)
        .no_commit()
        .rollback(|_, _| Err::<(), _>(io::Error::other("coverage rollback failed")))
        .build();
    assert!(matches!(
        failing_rollback.run_with_token_catching(&lock, failing_task),
        CapturedLifecycleOutcome::TaskFailed {
            error,
            rollback: CapturedFinalizationOutcome::Failed(rollback_error),
        } if error.to_string() == "coverage task failed"
            && rollback_error.to_string() == "coverage rollback failed"
    ));

    let panicking_rollback = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(prepare_quiet_coverage_token)
        .no_commit()
        .rollback(|_, _| -> Result<(), io::Error> { panic!("coverage rollback panic") })
        .build();
    assert!(matches!(
        panicking_rollback.run_with_token_catching(&lock, failing_task),
        CapturedLifecycleOutcome::TaskFailed {
            rollback: CapturedFinalizationOutcome::Panicked(panic),
            ..
        } if panic.phase() == PanicPhase::Rollback
    ));

    let no_rollback = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(prepare_quiet_coverage_token)
        .commit(|_| Ok::<(), io::Error>(()))
        .no_rollback()
        .build();
    assert!(matches!(
        no_rollback.run_with_token_catching(&lock, failing_task),
        CapturedLifecycleOutcome::TaskFailed {
            rollback: CapturedFinalizationOutcome::NotRequired,
            ..
        }
    ));

    let panicking_commit_drop = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(prepare_panicking_coverage_token)
        .no_commit()
        .rollback(|_, _| Ok::<(), io::Error>(()))
        .build();
    assert!(matches!(
        panicking_commit_drop.run_with_token_catching(&lock, successful_task),
        CapturedLifecycleOutcome::TaskSucceeded {
            value: 42,
            commit: CapturedFinalizationOutcome::Panicked(panic),
        } if panic.phase() == PanicPhase::Commit
    ));

    let panicking_rollback_drop = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(prepare_panicking_coverage_token)
        .commit(|_| Ok::<(), io::Error>(()))
        .no_rollback()
        .build();
    assert!(matches!(
        panicking_rollback_drop.run_with_token_catching(&lock, failing_task),
        CapturedLifecycleOutcome::TaskFailed {
            rollback: CapturedFinalizationOutcome::Panicked(panic),
            ..
        } if panic.phase() == PanicPhase::Rollback
    ));
}

/// Exercises every propagating lifecycle branch through one generic
/// monomorphization.
#[test]
fn test_run_propagating_covers_all_branches_with_one_task_type() {
    let lock = NoopLock;
    let successful_task = successful_coverage_task as CoverageTask;
    let failing_task = failing_coverage_task as CoverageTask;

    let initial_false = LifecycleDclExecutor::builder()
        .when(|| false)
        .prepare(prepare_quiet_coverage_token)
        .no_commit()
        .rollback(|_, _| Ok::<(), io::Error>(()))
        .build();
    assert!(matches!(
        initial_false.run_with_token(&lock, successful_task),
        LifecycleOutcome::InitialConditionNotMet
    ));

    let prepare_error = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(fail_coverage_prepare)
        .no_commit()
        .rollback(|_, _| Ok::<(), io::Error>(()))
        .build();
    assert!(matches!(
        prepare_error.run_with_token(&lock, successful_task),
        LifecycleOutcome::PrepareFailed(error)
            if error.to_string() == "coverage prepare failed"
    ));

    let checks = Arc::new(AtomicUsize::new(0));
    let second_false = LifecycleDclExecutor::builder()
        .when({
            let checks = Arc::clone(&checks);
            move || checks.fetch_add(1, Ordering::Relaxed) == 0
        })
        .prepare(prepare_quiet_coverage_token)
        .no_commit()
        .rollback(|_, _| Ok::<(), io::Error>(()))
        .build();
    assert!(matches!(
        second_false.run_with_token(&lock, successful_task),
        LifecycleOutcome::SecondConditionNotMet {
            rollback: FinalizationOutcome::Succeeded,
        }
    ));

    let task_paths = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(prepare_quiet_coverage_token)
        .no_commit()
        .rollback(|_, _| Ok::<(), io::Error>(()))
        .build();
    assert!(matches!(
        task_paths.run_with_token(&lock, successful_task),
        LifecycleOutcome::TaskSucceeded {
            value: 42,
            commit: FinalizationOutcome::NotRequired,
        }
    ));
    assert!(matches!(
        task_paths.run_with_token(&lock, failing_task),
        LifecycleOutcome::TaskFailed {
            error,
            rollback: FinalizationOutcome::Succeeded,
        } if error.to_string() == "coverage task failed"
    ));
    assert_original_coverage_task_panic(&task_paths, &lock);

    let successful_commit = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(prepare_quiet_coverage_token)
        .commit(|_| Ok::<(), io::Error>(()))
        .no_rollback()
        .build();
    assert!(matches!(
        successful_commit.run_with_token(&lock, successful_task),
        LifecycleOutcome::TaskSucceeded {
            value: 42,
            commit: FinalizationOutcome::Succeeded,
        }
    ));

    let failing_commit = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(prepare_quiet_coverage_token)
        .commit(|_| Err::<(), _>(io::Error::other("coverage commit failed")))
        .no_rollback()
        .build();
    assert!(matches!(
        failing_commit.run_with_token(&lock, successful_task),
        LifecycleOutcome::TaskSucceeded {
            value: 42,
            commit: FinalizationOutcome::Failed(error),
        } if error.to_string() == "coverage commit failed"
    ));

    let failing_rollback = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(prepare_quiet_coverage_token)
        .no_commit()
        .rollback(|_, _| Err::<(), _>(io::Error::other("coverage rollback failed")))
        .build();
    assert!(matches!(
        failing_rollback.run_with_token(&lock, failing_task),
        LifecycleOutcome::TaskFailed {
            error,
            rollback: FinalizationOutcome::Failed(rollback_error),
        } if error.to_string() == "coverage task failed"
            && rollback_error.to_string() == "coverage rollback failed"
    ));

    let no_rollback_task_error = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(prepare_quiet_coverage_token)
        .commit(|_| Ok::<(), io::Error>(()))
        .no_rollback()
        .build();
    assert!(matches!(
        no_rollback_task_error.run_with_token(&lock, failing_task),
        LifecycleOutcome::TaskFailed {
            rollback: FinalizationOutcome::NotRequired,
            ..
        }
    ));

    let panicking_rollback = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(prepare_quiet_coverage_token)
        .no_commit()
        .rollback(|_, _| -> Result<(), io::Error> { std::panic::panic_any(PanicOnDrop) })
        .build();
    assert_original_coverage_task_panic(&panicking_rollback, &lock);

    let no_rollback = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(prepare_quiet_coverage_token)
        .commit(|_| Ok::<(), io::Error>(()))
        .no_rollback()
        .build();
    assert_original_coverage_task_panic(&no_rollback, &lock);

    let panicking_token = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(prepare_panicking_payload_coverage_token)
        .commit(|_| Ok::<(), io::Error>(()))
        .no_rollback()
        .build();
    assert_original_coverage_task_panic(&panicking_token, &lock);
}

/// Verifies a failed initial check bypasses every lifecycle callback and lock.
#[test]
fn test_run_initial_false_does_not_prepare_or_finalize() {
    let prepare_calls = Arc::new(AtomicUsize::new(0));
    let commit_calls = Arc::new(AtomicUsize::new(0));
    let rollback_calls = Arc::new(AtomicUsize::new(0));
    let executor = LifecycleDclExecutor::builder()
        .when(|| false)
        .prepare({
            let prepare_calls = Arc::clone(&prepare_calls);
            move || {
                prepare_calls.fetch_add(1, Ordering::Relaxed);
                Ok::<(), io::Error>(())
            }
        })
        .commit({
            let commit_calls = Arc::clone(&commit_calls);
            move |_| {
                commit_calls.fetch_add(1, Ordering::Relaxed);
                Ok::<(), io::Error>(())
            }
        })
        .rollback({
            let rollback_calls = Arc::clone(&rollback_calls);
            move |_, _| {
                rollback_calls.fetch_add(1, Ordering::Relaxed);
                Ok::<(), io::Error>(())
            }
        })
        .build();

    let outcome = executor.run_catching(&Mutex::new(()), || Ok::<(), io::Error>(()));

    assert!(matches!(outcome, CapturedLifecycleOutcome::InitialConditionNotMet));
    assert_eq!(prepare_calls.load(Ordering::Relaxed), 0);
    assert_eq!(commit_calls.load(Ordering::Relaxed), 0);
    assert_eq!(rollback_calls.load(Ordering::Relaxed), 0);
}

/// Verifies a prepare error preserves its error and never calls rollback.
#[test]
fn test_run_prepare_error_does_not_rollback_without_token() {
    let rollback_calls = Arc::new(AtomicUsize::new(0));
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Err::<u32, _>(io::Error::other("prepare failed")))
        .no_commit()
        .rollback({
            let rollback_calls = Arc::clone(&rollback_calls);
            move |_, _| {
                rollback_calls.fetch_add(1, Ordering::Relaxed);
                Ok::<(), io::Error>(())
            }
        })
        .build();

    let outcome = executor.run_catching(&Mutex::new(()), || Ok::<(), io::Error>(()));

    match outcome {
        CapturedLifecycleOutcome::PrepareFailed(error) => {
            assert_eq!(error.to_string(), "prepare failed");
        }
        _ => panic!("expected prepare failure"),
    }
    assert_eq!(rollback_calls.load(Ordering::Relaxed), 0);
}

/// Verifies a captured initial predicate panic does not start preparation.
#[test]
fn test_run_captures_initial_predicate_panic_before_prepare() {
    let prepare_calls = Arc::new(AtomicUsize::new(0));
    let executor = LifecycleDclExecutor::builder()
        .when(|| panic!("initial predicate panic"))
        .prepare({
            let prepare_calls = Arc::clone(&prepare_calls);
            move || {
                prepare_calls.fetch_add(1, Ordering::Relaxed);
                Ok::<(), io::Error>(())
            }
        })
        .no_commit()
        .rollback(|_, _| Ok::<(), io::Error>(()))
        .build();

    let outcome = executor.run_catching(&Mutex::new(()), || Ok::<(), io::Error>(()));

    assert!(matches!(
        outcome,
        CapturedLifecycleOutcome::InitialConditionCheckPanicked(panic)
            if panic.phase() == PanicPhase::InitialConditionCheck
    ));
    assert_eq!(prepare_calls.load(Ordering::Relaxed), 0);
}

/// Verifies a captured prepare panic reports no execution and cannot roll back
/// because no token was produced.
#[test]
fn test_run_captures_prepare_panic_without_rollback() {
    let rollback_calls = Arc::new(AtomicUsize::new(0));
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| -> Result<(), io::Error> { panic!("prepare panic") })
        .no_commit()
        .rollback({
            let rollback_calls = Arc::clone(&rollback_calls);
            move |_, _| {
                rollback_calls.fetch_add(1, Ordering::Relaxed);
                Ok::<(), io::Error>(())
            }
        })
        .build();

    let outcome = executor.run_catching(&Mutex::new(()), || Ok::<(), io::Error>(()));

    assert!(matches!(
        outcome,
        CapturedLifecycleOutcome::PreparePanicked(panic)
            if panic.phase() == PanicPhase::Prepare
    ));
    assert_eq!(rollback_calls.load(Ordering::Relaxed), 0);
}

/// Verifies the capturing state machine retains the outer-false fast exit.
#[test]
fn test_run_catching_initial_false_does_not_prepare() {
    let prepare_calls = Arc::new(AtomicUsize::new(0));
    let executor = LifecycleDclExecutor::builder()
        .when(|| false)
        .prepare({
            let prepare_calls = Arc::clone(&prepare_calls);
            move || {
                prepare_calls.fetch_add(1, Ordering::Relaxed);
                Ok::<(), io::Error>(())
            }
        })
        .no_commit()
        .rollback(|_, _| Ok::<(), io::Error>(()))
        .build();

    let outcome = executor.run_catching(&Mutex::new(()), || Ok::<(), io::Error>(()));

    assert!(matches!(outcome, CapturedLifecycleOutcome::InitialConditionNotMet));
    assert_eq!(prepare_calls.load(Ordering::Relaxed), 0);
}

/// Verifies skipped task cleanup is captured by both lifecycle entry points.
#[test]
fn test_catching_initial_false_captures_task_cleanup_panic() {
    for with_token in [false, true] {
        let prepare_calls = Arc::new(AtomicUsize::new(0));
        let commit_calls = Arc::new(AtomicUsize::new(0));
        let rollback_calls = Arc::new(AtomicUsize::new(0));
        let executor = LifecycleDclExecutor::builder()
            .when(|| false)
            .prepare({
                let prepare_calls = Arc::clone(&prepare_calls);
                move || {
                    prepare_calls.fetch_add(1, Ordering::Relaxed);
                    Ok::<(), io::Error>(())
                }
            })
            .commit({
                let commit_calls = Arc::clone(&commit_calls);
                move |_| {
                    commit_calls.fetch_add(1, Ordering::Relaxed);
                    Ok::<(), io::Error>(())
                }
            })
            .rollback({
                let rollback_calls = Arc::clone(&rollback_calls);
                move |_, _| {
                    rollback_calls.fetch_add(1, Ordering::Relaxed);
                    Ok::<(), io::Error>(())
                }
            })
            .build();
        let lock = crate::support::CountingLock::new();
        let captured = PanicOnDrop;
        let outcome = if with_token {
            executor.run_with_token_catching(&lock, move |_| {
                drop(captured);
                Ok::<(), io::Error>(())
            })
        } else {
            executor.run_catching(&lock, move || {
                drop(captured);
                Ok::<(), io::Error>(())
            })
        };

        assert!(matches!(
            outcome,
            CapturedLifecycleOutcome::TaskCleanupPanicked(panic)
                if panic.phase() == PanicPhase::TaskCleanup
        ));
        assert_eq!(prepare_calls.load(Ordering::Relaxed), 0);
        assert_eq!(commit_calls.load(Ordering::Relaxed), 0);
        assert_eq!(rollback_calls.load(Ordering::Relaxed), 0);
        assert_eq!(lock.calls(), 0);
    }
}

/// Verifies existing predicate and prepare failures outrank task cleanup
/// panics.
#[test]
fn test_catching_early_failure_preserves_priority_over_task_cleanup_panic() {
    let lock = crate::support::CountingLock::new();
    for failure in ["predicate", "prepare-error", "prepare-panic"] {
        let prepare_calls = Arc::new(AtomicUsize::new(0));
        let commit_calls = Arc::new(AtomicUsize::new(0));
        let rollback_calls = Arc::new(AtomicUsize::new(0));
        let executor = LifecycleDclExecutor::builder()
            .when(move || match failure {
                "predicate" => panic!("original predicate panic"),
                _ => true,
            })
            .prepare({
                let prepare_calls = Arc::clone(&prepare_calls);
                move || {
                    prepare_calls.fetch_add(1, Ordering::Relaxed);
                    match failure {
                        "prepare-error" => Err::<(), _>(io::Error::other("original prepare error")),
                        "prepare-panic" => panic!("original prepare panic"),
                        _ => Ok::<(), io::Error>(()),
                    }
                }
            })
            .commit({
                let commit_calls = Arc::clone(&commit_calls);
                move |_| {
                    commit_calls.fetch_add(1, Ordering::Relaxed);
                    Ok::<(), io::Error>(())
                }
            })
            .rollback({
                let rollback_calls = Arc::clone(&rollback_calls);
                move |_, _| {
                    rollback_calls.fetch_add(1, Ordering::Relaxed);
                    Ok::<(), io::Error>(())
                }
            })
            .build();
        let captured = PanicOnDrop;
        let outcome = executor.run_with_token_catching(&lock, move |_| {
            drop(captured);
            Ok::<(), io::Error>(())
        });

        match (failure, outcome) {
            ("predicate", CapturedLifecycleOutcome::InitialConditionCheckPanicked(panic)) => {
                assert_eq!(panic.message(), Some("original predicate panic"));
            }
            ("prepare-error", CapturedLifecycleOutcome::PrepareFailed(error)) => {
                assert_eq!(error.to_string(), "original prepare error");
            }
            ("prepare-panic", CapturedLifecycleOutcome::PreparePanicked(panic)) => {
                assert_eq!(panic.message(), Some("original prepare panic"));
            }
            (_, outcome) => panic!("unexpected outcome: {outcome:?}"),
        }
        assert_eq!(
            prepare_calls.load(Ordering::Relaxed),
            usize::from(failure != "predicate")
        );
        assert_eq!(commit_calls.load(Ordering::Relaxed), 0);
        assert_eq!(rollback_calls.load(Ordering::Relaxed), 0);
    }
    assert_eq!(lock.calls(), 0);
}

/// Verifies discarding the secondary cleanup panic payload cannot escape.
#[test]
fn test_catching_task_cleanup_contains_panicking_panic_payload_drop() {
    struct CleanupPanicsWithPanickingPayload;
    impl Drop for CleanupPanicsWithPanickingPayload {
        fn drop(&mut self) {
            std::panic::panic_any(PanicOnDrop);
        }
    }

    for failure in ["predicate", "prepare-error", "prepare-panic"] {
        for with_token in [false, true] {
            let executor = LifecycleDclExecutor::builder()
                .when(move || match failure {
                    "predicate" => panic!("primary predicate"),
                    _ => true,
                })
                .prepare(move || match failure {
                    "prepare-error" => Err::<(), _>(io::Error::other("primary prepare error")),
                    "prepare-panic" => panic!("primary prepare panic"),
                    _ => Ok::<(), io::Error>(()),
                })
                .no_commit()
                .rollback(|_, _| Ok::<(), io::Error>(()))
                .build();
            let captured = CleanupPanicsWithPanickingPayload;
            let outer = catch_unwind(AssertUnwindSafe(|| {
                if with_token {
                    executor.run_with_token_catching(&Mutex::new(()), move |_| {
                        drop(captured);
                        Ok::<(), io::Error>(())
                    })
                } else {
                    executor.run_catching(&Mutex::new(()), move || {
                        drop(captured);
                        Ok::<(), io::Error>(())
                    })
                }
            }));
            let outcome = outer.expect("discarded cleanup panic payload destructor must be contained");
            match (failure, outcome) {
                ("predicate", CapturedLifecycleOutcome::InitialConditionCheckPanicked(info)) => {
                    assert_eq!(info.message(), Some("primary predicate"))
                }
                ("prepare-error", CapturedLifecycleOutcome::PrepareFailed(error)) => {
                    assert_eq!(error.to_string(), "primary prepare error")
                }
                ("prepare-panic", CapturedLifecycleOutcome::PreparePanicked(info)) => {
                    assert_eq!(info.message(), Some("primary prepare panic"))
                }
                (_, other) => panic!("unexpected primary result: {other:?}"),
            }
        }
    }
}

/// Verifies the capturing state machine retains a returned prepare error.
#[test]
fn test_run_catching_prepare_error_preserves_lifecycle_error() {
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Err::<(), _>(io::Error::other("prepare failed")))
        .no_commit()
        .rollback(|_, _| Ok::<(), io::Error>(()))
        .build();

    let outcome = executor.run_catching(&Mutex::new(()), || Ok::<(), io::Error>(()));

    assert!(matches!(
        outcome,
        CapturedLifecycleOutcome::PrepareFailed(error)
            if error.to_string() == "prepare failed"
    ));
}

/// Verifies a failed second check rolls back its token after the lock is
/// released.
#[test]
fn test_run_second_false_rolls_back_after_unlock() {
    let lock = Arc::new(Mutex::new(()));
    let checks = Arc::new(AtomicUsize::new(0));
    let rolled_back_token = Arc::new(AtomicUsize::new(0));
    let saw_condition_cause = Arc::new(AtomicBool::new(false));
    let rollback_obtained_lock = Arc::new(AtomicBool::new(false));
    let executor = LifecycleDclExecutor::builder()
        .when({
            let checks = Arc::clone(&checks);
            move || checks.fetch_add(1, Ordering::Relaxed) == 0
        })
        .prepare(|| Ok::<usize, io::Error>(17))
        .no_commit()
        .rollback({
            let lock = lock.clone();
            let rolled_back_token = Arc::clone(&rolled_back_token);
            let saw_condition_cause = Arc::clone(&saw_condition_cause);
            let rollback_obtained_lock = Arc::clone(&rollback_obtained_lock);
            move |token, cause| {
                rolled_back_token.store(token, Ordering::Relaxed);
                saw_condition_cause.store(matches!(cause, RollbackCause::ConditionNotMet), Ordering::Relaxed);
                rollback_obtained_lock.store(lock.try_lock().is_ok(), Ordering::Relaxed);
                Ok::<(), io::Error>(())
            }
        })
        .build();

    let outcome = executor.run(&lock, || Ok::<(), io::Error>(()));

    assert!(matches!(
        outcome,
        LifecycleOutcome::SecondConditionNotMet {
            rollback: FinalizationOutcome::Succeeded,
        }
    ));
    assert_eq!(rolled_back_token.load(Ordering::Relaxed), 17);
    assert!(saw_condition_cause.load(Ordering::Relaxed));
    assert!(rollback_obtained_lock.load(Ordering::Relaxed));
}

/// Verifies panic capture preserves the second-false rollback path.
#[test]
fn test_run_catching_second_false_rolls_back() {
    let checks = Arc::new(AtomicUsize::new(0));
    let rolled_back_token = Arc::new(AtomicUsize::new(0));
    let saw_condition_cause = Arc::new(AtomicBool::new(false));
    let executor = LifecycleDclExecutor::builder()
        .when({
            let checks = Arc::clone(&checks);
            move || checks.fetch_add(1, Ordering::Relaxed) == 0
        })
        .prepare(|| Ok::<usize, io::Error>(17))
        .no_commit()
        .rollback({
            let rolled_back_token = Arc::clone(&rolled_back_token);
            let saw_condition_cause = Arc::clone(&saw_condition_cause);
            move |token, cause| {
                rolled_back_token.store(token, Ordering::Relaxed);
                saw_condition_cause.store(matches!(cause, RollbackCause::ConditionNotMet), Ordering::Relaxed);
                Ok::<(), io::Error>(())
            }
        })
        .build();

    let outcome = executor.run_catching(&Mutex::new(()), || Ok::<(), io::Error>(()));

    assert!(matches!(
        outcome,
        CapturedLifecycleOutcome::SecondConditionNotMet {
            rollback: CapturedFinalizationOutcome::Succeeded,
        }
    ));
    assert_eq!(rolled_back_token.load(Ordering::Relaxed), 17);
    assert!(saw_condition_cause.load(Ordering::Relaxed));
}

/// Verifies a captured second predicate panic releases the lock and supplies
/// its precise phase to rollback.
#[test]
fn test_run_captures_second_predicate_panic_then_rolls_back() {
    let checks = Arc::new(AtomicUsize::new(0));
    let rollback_phase = Arc::new(Mutex::new(None));
    let executor = LifecycleDclExecutor::builder()
        .when({
            let checks = Arc::clone(&checks);
            move || {
                if checks.fetch_add(1, Ordering::Relaxed) == 0 {
                    true
                } else {
                    panic!("second predicate panic")
                }
            }
        })
        .prepare(|| Ok::<(), io::Error>(()))
        .no_commit()
        .rollback({
            let rollback_phase = Arc::clone(&rollback_phase);
            move |_, cause| {
                let RollbackCause::Panicked(panic) = cause else {
                    panic!("expected panic rollback cause");
                };
                *rollback_phase
                    .lock()
                    .expect("rollback phase mutex should not be poisoned") = Some(panic.phase());
                Ok::<(), io::Error>(())
            }
        })
        .build();

    let outcome = executor.run_catching(&Mutex::new(()), || Ok::<(), io::Error>(()));

    assert!(matches!(
        outcome,
        CapturedLifecycleOutcome::ExecutionPanicked {
            panic,
            rollback: CapturedFinalizationOutcome::Succeeded,
        }
            if panic.phase() == PanicPhase::SecondConditionCheck
    ));
    assert_eq!(
        *rollback_phase
            .lock()
            .expect("rollback phase mutex should not be poisoned"),
        Some(PanicPhase::SecondConditionCheck)
    );
}

/// Verifies a poisoned lock is classified during acquisition and the prepared
/// token is rolled back after the failed locked phase.
#[test]
fn test_run_captures_poisoned_lock_acquisition_then_rolls_back() {
    let lock = Arc::new(Mutex::new(()));
    let poison_lock = lock.clone();
    let poison_result = catch_unwind(AssertUnwindSafe(|| {
        let _guard = poison_lock.lock().expect("standard mutex should start unpoisoned");
        panic!("poison lifecycle lock");
    }));
    assert!(poison_result.is_err());
    let rollback_phase = Arc::new(Mutex::new(None));
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<(), io::Error>(()))
        .no_commit()
        .rollback({
            let rollback_phase = Arc::clone(&rollback_phase);
            move |_, cause| {
                let RollbackCause::Panicked(panic) = cause else {
                    panic!("expected panic rollback cause");
                };
                *rollback_phase
                    .lock()
                    .expect("rollback phase mutex should not be poisoned") = Some(panic.phase());
                Ok::<(), io::Error>(())
            }
        })
        .build();

    let outcome = executor.run_catching(&lock, || Ok::<(), io::Error>(()));

    assert!(matches!(
        outcome,
        CapturedLifecycleOutcome::ExecutionPanicked {
            panic,
            rollback: CapturedFinalizationOutcome::Succeeded,
        }
            if panic.phase() == PanicPhase::LockAcquisition
    ));
    assert_eq!(
        *rollback_phase
            .lock()
            .expect("rollback phase mutex should not be poisoned"),
        Some(PanicPhase::LockAcquisition)
    );
}

/// Verifies a captured guard-drop panic is supplied to rollback with its lock
/// release phase.
#[test]
fn test_run_captures_lock_release_panic_then_rolls_back() {
    let rollback_phase = Arc::new(Mutex::new(None));
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<(), io::Error>(()))
        .no_commit()
        .rollback({
            let rollback_phase = Arc::clone(&rollback_phase);
            move |_, cause| {
                let RollbackCause::Panicked(panic) = cause else {
                    panic!("expected panic rollback cause");
                };
                *rollback_phase
                    .lock()
                    .expect("rollback phase mutex should not be poisoned") = Some(panic.phase());
                Ok::<(), io::Error>(())
            }
        })
        .build();

    let outcome = executor.run_catching(&PanickingReleaseLock, || Ok::<u32, io::Error>(7));

    assert!(matches!(
        outcome,
        CapturedLifecycleOutcome::ExecutionPanicked {
            panic,
            rollback: CapturedFinalizationOutcome::Succeeded,
        } if panic.phase() == PanicPhase::LockRelease
    ));
    assert_eq!(
        rollback_phase
            .lock()
            .expect("rollback phase mutex should not be poisoned")
            .as_ref(),
        Some(&PanicPhase::LockRelease)
    );
}

/// Verifies task success commits the token after releasing the executor lock.
#[test]
fn test_run_success_commits_after_unlock() {
    let lock = Arc::new(Mutex::new(()));
    let committed_token = Arc::new(AtomicUsize::new(0));
    let commit_obtained_lock = Arc::new(AtomicBool::new(false));
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<usize, io::Error>(23))
        .commit({
            let lock = lock.clone();
            let committed_token = Arc::clone(&committed_token);
            let commit_obtained_lock = Arc::clone(&commit_obtained_lock);
            move |token| {
                committed_token.store(token, Ordering::Relaxed);
                commit_obtained_lock.store(lock.try_lock().is_ok(), Ordering::Relaxed);
                Ok::<(), io::Error>(())
            }
        })
        .no_rollback()
        .build();

    let outcome = executor.run(&lock, || Ok::<u32, io::Error>(42));

    assert!(matches!(
        outcome,
        LifecycleOutcome::TaskSucceeded {
            value: 42,
            commit: FinalizationOutcome::Succeeded,
        }
    ));
    assert_eq!(committed_token.load(Ordering::Relaxed), 23);
    assert!(commit_obtained_lock.load(Ordering::Relaxed));
}

/// Verifies task failure supplies a borrowed view of the original error and
/// still returns that owned error in the report.
#[test]
fn test_run_task_error_rolls_back_with_original_error_view() {
    let rollback_message = Arc::new(Mutex::new(None));
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<(), io::Error>(()))
        .no_commit()
        .rollback({
            let rollback_message = Arc::clone(&rollback_message);
            move |_, cause| {
                let RollbackCause::TaskFailed(error) = cause else {
                    panic!("expected task failure cause");
                };
                let error = error
                    .downcast_ref::<io::Error>()
                    .expect("rollback should see the original io::Error");
                *rollback_message
                    .lock()
                    .expect("rollback message mutex should not be poisoned") = Some(error.to_string());
                Ok::<(), io::Error>(())
            }
        })
        .build();

    let outcome = executor.run(&Mutex::new(()), || Err::<(), _>(io::Error::other("task failed")));

    match outcome {
        LifecycleOutcome::TaskFailed {
            error,
            rollback: FinalizationOutcome::Succeeded,
        } => {
            assert_eq!(error.to_string(), "task failed");
        }
        _ => panic!("expected task failure"),
    }
    assert_eq!(
        rollback_message
            .lock()
            .expect("rollback message mutex should not be poisoned")
            .as_deref(),
        Some("task failed")
    );
}

/// Verifies task changes to a per-invocation token are visible to commit.
#[test]
fn test_run_with_token_commits_task_updates() {
    let committed_token = Arc::new(Mutex::new(None));
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<Vec<&'static str>, io::Error>(vec!["prepare"]))
        .commit({
            let committed_token = Arc::clone(&committed_token);
            move |token| {
                *committed_token
                    .lock()
                    .expect("committed token mutex should not be poisoned") = Some(token);
                Ok::<(), io::Error>(())
            }
        })
        .no_rollback()
        .build();

    let outcome = executor.run_with_token(&Mutex::new(()), |token| {
        token.push("task");
        Ok::<usize, io::Error>(token.len())
    });

    assert!(matches!(
        outcome,
        LifecycleOutcome::TaskSucceeded {
            value: 2,
            commit: FinalizationOutcome::Succeeded,
        }
    ));
    assert_eq!(
        committed_token
            .lock()
            .expect("committed token mutex should not be poisoned")
            .as_deref(),
        Some(["prepare", "task"].as_slice())
    );
}

/// Verifies commit failure does not overwrite task success.
#[test]
fn test_run_commit_failure_preserves_success() {
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<(), io::Error>(()))
        .commit(|_| Err::<(), _>(io::Error::other("commit failed")))
        .no_rollback()
        .build();

    let outcome = executor.run_catching(&Mutex::new(()), || Ok::<u32, io::Error>(42));

    match outcome {
        CapturedLifecycleOutcome::TaskSucceeded {
            value: 42,
            commit: CapturedFinalizationOutcome::Failed(error),
        } => {
            assert_eq!(error.to_string(), "commit failed");
        }
        _ => panic!("expected commit failure"),
    }
}

/// Verifies a captured commit panic remains beside the task success.
#[test]
fn test_run_captures_commit_panic_without_overwriting_success() {
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<(), io::Error>(()))
        .commit(|_| -> Result<(), io::Error> { panic!("commit panic") })
        .no_rollback()
        .build();

    let outcome = executor.run_catching(&Mutex::new(()), || Ok::<u32, io::Error>(42));

    assert!(matches!(
        outcome,
        CapturedLifecycleOutcome::TaskSucceeded {
            value: 42,
            commit: CapturedFinalizationOutcome::Panicked(panic),
        }
            if panic.phase() == PanicPhase::Commit
    ));
}

/// Verifies token destruction without a commit callback is captured as a
/// commit-phase panic while preserving task success.
#[test]
fn test_run_captures_token_drop_panic_without_commit() {
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<PanicOnDrop, io::Error>(PanicOnDrop))
        .no_commit()
        .rollback(|_, _| Ok::<(), io::Error>(()))
        .build();

    let outcome = executor.run_catching(&Mutex::new(()), || Ok::<u32, io::Error>(42));

    assert!(matches!(
        outcome,
        CapturedLifecycleOutcome::TaskSucceeded {
            value: 42,
            commit: CapturedFinalizationOutcome::Panicked(panic),
        }
            if panic.phase() == PanicPhase::Commit
                && panic.message() == Some("secondary token drop panic")
    ));
}

/// Verifies captured callback execution preserves simultaneous task and
/// rollback errors.
#[test]
fn test_run_catching_task_and_rollback_errors_preserves_both() {
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<(), io::Error>(()))
        .no_commit()
        .rollback(|_, _| Err::<(), _>(io::Error::other("rollback failed")))
        .build();

    let outcome = executor.run_catching(&Mutex::new(()), || Err::<(), _>(io::Error::other("task failed")));

    assert!(matches!(
        outcome,
        CapturedLifecycleOutcome::TaskFailed {
            error,
            rollback: CapturedFinalizationOutcome::Failed(rollback_error),
        } if error.to_string() == "task failed"
            && rollback_error.to_string() == "rollback failed"
    ));
}

/// Verifies a cloned lifecycle executor shares callbacks while retaining an
/// independent invocation token.
#[test]
fn test_clone_shares_lifecycle_callbacks() {
    let commit_calls = Arc::new(AtomicUsize::new(0));
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<u32, io::Error>(17))
        .commit({
            let commit_calls = Arc::clone(&commit_calls);
            move |token| {
                assert_eq!(token, 17);
                commit_calls.fetch_add(1, Ordering::Relaxed);
                Ok::<(), io::Error>(())
            }
        })
        .no_rollback()
        .build();
    let cloned = executor.clone();

    let outcome = cloned.run(&Mutex::new(()), || Ok::<u32, io::Error>(42));

    assert!(matches!(
        outcome,
        LifecycleOutcome::TaskSucceeded {
            value: 42,
            commit: FinalizationOutcome::Succeeded,
        }
    ));
    assert_eq!(commit_calls.load(Ordering::Relaxed), 1);
}

/// Verifies rollback failure does not overwrite the original task error.
#[test]
fn test_run_rollback_failure_preserves_task_error() {
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<(), io::Error>(()))
        .no_commit()
        .rollback(|_, _| Err::<(), _>(io::Error::other("rollback failed")))
        .build();

    let outcome = executor.run(&Mutex::new(()), || Err::<(), _>(io::Error::other("task failed")));

    assert!(matches!(
        outcome,
        LifecycleOutcome::TaskFailed {
            rollback: FinalizationOutcome::Failed(_),
            ..
        }
    ));
}

/// Verifies captured task panic is rolled back with its original phase.
#[test]
fn test_run_captured_task_panic_rolls_back() {
    let rollback_phase = Arc::new(Mutex::new(None));
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<(), io::Error>(()))
        .no_commit()
        .rollback({
            let rollback_phase = Arc::clone(&rollback_phase);
            move |_, cause| {
                let RollbackCause::Panicked(panic) = cause else {
                    panic!("expected panic rollback cause");
                };
                *rollback_phase
                    .lock()
                    .expect("rollback phase mutex should not be poisoned") = Some(panic.phase());
                Ok::<(), io::Error>(())
            }
        })
        .build();

    let outcome: CapturedLifecycleOutcome<(), io::Error, io::Error> =
        executor.run_catching(&Mutex::new(()), || panic!("task panic"));

    assert!(matches!(
        outcome,
        CapturedLifecycleOutcome::ExecutionPanicked {
            panic,
            rollback: CapturedFinalizationOutcome::Succeeded,
        } if panic.phase() == PanicPhase::Task
    ));
    assert_eq!(
        *rollback_phase
            .lock()
            .expect("rollback phase mutex should not be poisoned"),
        Some(PanicPhase::Task)
    );
}

/// Verifies a rollback panic is retained independently from the task panic.
#[test]
fn test_run_captured_task_and_rollback_panics_preserves_both() {
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<(), io::Error>(()))
        .no_commit()
        .rollback(|_, _| panic!("rollback panic"))
        .build();

    let outcome: CapturedLifecycleOutcome<(), io::Error, io::Error> =
        executor.run_catching(&Mutex::new(()), || panic!("task panic"));

    assert!(matches!(
        outcome,
        CapturedLifecycleOutcome::ExecutionPanicked {
            panic,
            rollback: CapturedFinalizationOutcome::Panicked(rollback_panic),
        } if panic.phase() == PanicPhase::Task
            && rollback_panic.phase() == PanicPhase::Rollback
    ));
}

/// Verifies token destruction without a rollback callback is captured as a
/// rollback-phase panic without replacing the task error.
#[test]
fn test_run_captures_token_drop_panic_without_rollback() {
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<PanicOnDrop, io::Error>(PanicOnDrop))
        .commit(|_| Ok::<(), io::Error>(()))
        .no_rollback()
        .build();

    let outcome = executor.run_catching(&Mutex::new(()), || Err::<(), _>(io::Error::other("task failed")));

    assert!(matches!(
        outcome,
        CapturedLifecycleOutcome::TaskFailed {
            error,
            rollback: CapturedFinalizationOutcome::Panicked(panic),
        } if error.to_string() == "task failed"
            && panic.phase() == PanicPhase::Rollback
                && panic.message() == Some("secondary token drop panic")
    ));
}

/// Verifies disabled capture rolls back a locked-phase panic before resuming
/// the original payload.
#[test]
fn test_run_uncaptured_task_panic_rolls_back_then_resumes_original() {
    let rollback_calls = Arc::new(AtomicUsize::new(0));
    let lock = Arc::new(Mutex::new(()));
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<(), io::Error>(()))
        .no_commit()
        .rollback({
            let rollback_calls = Arc::clone(&rollback_calls);
            let lock = Arc::clone(&lock);
            move |_, cause| {
                assert!(matches!(cause, RollbackCause::Panicked(info) if info.phase() == PanicPhase::Task));
                assert!(lock.is_poisoned());
                assert!(matches!(lock.try_lock(), Err(std::sync::TryLockError::Poisoned(_))));
                rollback_calls.fetch_add(1, Ordering::Relaxed);
                Ok::<(), io::Error>(())
            }
        })
        .build();

    let panic_result = catch_unwind(AssertUnwindSafe(|| {
        let _: LifecycleOutcome<(), io::Error, io::Error> = executor.run(&lock, || panic!("original task panic"));
    }));

    let payload = panic_result.expect_err("task panic should resume unwinding");
    assert_eq!(payload.downcast_ref::<&str>(), Some(&"original task panic"));
    assert_eq!(rollback_calls.load(Ordering::Relaxed), 1);
}

#[test]
fn test_run_with_token_rolls_back_mutated_token_after_error_or_panic() {
    for panic_task in [false, true] {
        let observed = Arc::new(AtomicUsize::new(0));
        let executor = LifecycleDclExecutor::builder()
            .when(|| true)
            .prepare(|| Ok::<usize, io::Error>(3))
            .no_commit()
            .rollback({
                let observed = Arc::clone(&observed);
                move |token, _| {
                    observed.store(token, Ordering::Relaxed);
                    Ok::<(), io::Error>(())
                }
            })
            .build();
        if panic_task {
            let caught = catch_unwind(AssertUnwindSafe(|| {
                executor.run_with_token(&Mutex::new(()), |token| -> Result<(), io::Error> {
                    *token = 17;
                    panic!("mutating task panic")
                })
            }));
            assert_eq!(caught.unwrap_err().downcast_ref::<&str>(), Some(&"mutating task panic"));
        } else {
            let result = executor.run_with_token(&Mutex::new(()), |token| {
                *token = 19;
                Err::<(), _>(io::Error::other("mutating task error"))
            });
            assert!(matches!(result, LifecycleOutcome::TaskFailed { .. }));
        }
        assert_eq!(observed.load(Ordering::Relaxed), if panic_task { 17 } else { 19 });
    }
}

#[test]
fn test_lifecycle_lock_phase_double_panics_are_contained_in_subprocess() {
    run_test_in_subprocess(
        "double_checked::lifecycle_dcl_executor_tests::test_lifecycle_lock_phase_double_panics_are_contained_in_subprocess",
        Duration::from_secs(30),
        lifecycle_double_panic_scenarios,
    ).expect("lifecycle double-panic scenarios must not abort");
}

fn lifecycle_double_panic_scenarios() {
    for phase in [
        PanicPhase::LockAcquisition,
        PanicPhase::SecondConditionCheck,
        PanicPhase::LockRelease,
    ] {
        let rollbacks = Arc::new(AtomicUsize::new(0));
        let checks = Arc::new(AtomicUsize::new(0));
        let executor = LifecycleDclExecutor::builder()
            .when({
                let checks = Arc::clone(&checks);
                move || match phase {
                    PanicPhase::SecondConditionCheck if checks.fetch_add(1, Ordering::Relaxed) > 0 => {
                        panic!("primary second check")
                    }
                    _ => true,
                }
            })
            .prepare(|| Ok::<(), io::Error>(()))
            .no_commit()
            .rollback({
                let rollbacks = Arc::clone(&rollbacks);
                move |_, _| {
                    rollbacks.fetch_add(1, Ordering::Relaxed);
                    Ok::<(), io::Error>(())
                }
            })
            .build();
        let poisoned = Mutex::new(());
        match phase {
            PanicPhase::LockAcquisition => {
                let _ = catch_unwind(AssertUnwindSafe(|| {
                    let _guard = poisoned.lock().unwrap();
                    panic!("poison source");
                }));
                let captured = PanicOnDrop;
                let outcome = executor.run_with_token_catching(&poisoned, move |_| {
                    let _ = &captured;
                    Ok::<(), io::Error>(())
                });
                assert!(
                    matches!(outcome, CapturedLifecycleOutcome::ExecutionPanicked { panic, .. } if panic.phase() == phase)
                );
            }
            PanicPhase::SecondConditionCheck => {
                let captured = PanicOnDrop;
                let outcome = executor.run_with_token_catching(&NoopLock, move |_| {
                    let _ = &captured;
                    Err::<(), PanicOnDropError>(PanicOnDropError)
                });
                assert!(
                    matches!(outcome, CapturedLifecycleOutcome::ExecutionPanicked { panic, .. } if panic.phase() == phase)
                );
            }
            PanicPhase::LockRelease => {
                let outcome = executor
                    .run_with_token_catching(&PanickingReleaseLock, |_| Ok::<PanicOnDrop, io::Error>(PanicOnDrop));
                assert!(
                    matches!(outcome, CapturedLifecycleOutcome::ExecutionPanicked { panic, .. } if panic.phase() == phase)
                );
            }
            _ => unreachable!(),
        }
        assert_eq!(
            rollbacks.load(Ordering::Relaxed),
            1,
            "prepared token must roll back in {phase:?}"
        );
    }
    for catching in [true, false] {
        let rollbacks = Arc::new(AtomicUsize::new(0));
        let checks = Arc::new(AtomicUsize::new(0));
        let executor = LifecycleDclExecutor::builder()
            .when({
                let checks = Arc::clone(&checks);
                move || checks.fetch_add(1, Ordering::Relaxed) == 0
            })
            .prepare(|| Ok::<(), io::Error>(()))
            .no_commit()
            .rollback({
                let rollbacks = Arc::clone(&rollbacks);
                move |_, _| {
                    rollbacks.fetch_add(1, Ordering::Relaxed);
                    Ok::<(), io::Error>(())
                }
            })
            .build();
        let captured = PanicOnDrop;
        if catching {
            let outcome = executor.run_with_token_catching(&PanickingReleaseLock, move |_| {
                let _ = &captured;
                Ok::<(), io::Error>(())
            });
            assert!(
                matches!(outcome, CapturedLifecycleOutcome::ExecutionPanicked { panic, .. }
                if panic.phase() == PanicPhase::LockRelease
                    && panic.message() == Some("lock release panic"))
            );
        } else {
            let payload = catch_unwind(AssertUnwindSafe(|| {
                executor.run_with_token(&PanickingReleaseLock, move |_| {
                    let _ = &captured;
                    Ok::<(), io::Error>(())
                })
            }))
            .expect_err("non-catching release panic must resume");
            assert_eq!(payload.downcast_ref::<&str>(), Some(&"lock release panic"));
        }
        assert_eq!(rollbacks.load(Ordering::Relaxed), 1);
    }
    for error_case in [false, true] {
        let rollbacks = Arc::new(AtomicUsize::new(0));
        let executor = LifecycleDclExecutor::builder()
            .when(|| true)
            .prepare(|| Ok::<(), io::Error>(()))
            .no_commit()
            .rollback({
                let rollbacks = Arc::clone(&rollbacks);
                move |_, _| {
                    rollbacks.fetch_add(1, Ordering::Relaxed);
                    Ok::<(), io::Error>(())
                }
            })
            .build();
        let outcome = executor.run_with_token_catching(&PanickingReleaseLock, |_| {
            if error_case {
                Err::<PanicOnDrop, PanicOnDropError>(PanicOnDropError)
            } else {
                Ok::<PanicOnDrop, PanicOnDropError>(PanicOnDrop)
            }
        });
        assert!(
            matches!(outcome, CapturedLifecycleOutcome::ExecutionPanicked { panic, .. } if panic.phase() == PanicPhase::LockRelease)
        );
        assert_eq!(rollbacks.load(Ordering::Relaxed), 1);
    }
    for phase in [
        PanicPhase::LockAcquisition,
        PanicPhase::SecondConditionCheck,
        PanicPhase::LockRelease,
    ] {
        let rollbacks = Arc::new(AtomicUsize::new(0));
        let checks = Arc::new(AtomicUsize::new(0));
        let executor = LifecycleDclExecutor::builder()
            .when({
                let checks = Arc::clone(&checks);
                move || match phase {
                    PanicPhase::SecondConditionCheck if checks.fetch_add(1, Ordering::Relaxed) > 0 => {
                        panic!("original second check")
                    }
                    _ => true,
                }
            })
            .prepare(|| Ok::<(), io::Error>(()))
            .no_commit()
            .rollback({
                let rollbacks = Arc::clone(&rollbacks);
                move |_, _| {
                    rollbacks.fetch_add(1, Ordering::Relaxed);
                    Ok::<(), io::Error>(())
                }
            })
            .build();
        let lock = Mutex::new(());
        let result = match phase {
            PanicPhase::LockAcquisition => {
                let _ = catch_unwind(AssertUnwindSafe(|| {
                    let _guard = lock.lock().unwrap();
                    panic!("poison source");
                }));
                let captured = PanicOnDrop;
                catch_unwind(AssertUnwindSafe(|| {
                    executor.run_with_token(&lock, move |_| {
                        let _ = &captured;
                        Err::<(), PanicOnDropError>(PanicOnDropError)
                    })
                }))
            }
            PanicPhase::SecondConditionCheck => catch_unwind(AssertUnwindSafe(|| {
                executor.run_with_token(&NoopLock, {
                    let captured = PanicOnDrop;
                    move |_| {
                        let _ = &captured;
                        Err::<(), PanicOnDropError>(PanicOnDropError)
                    }
                })
            })),
            PanicPhase::LockRelease => catch_unwind(AssertUnwindSafe(|| {
                executor.run_with_token(&PanickingReleaseLock, |_| Err::<(), PanicOnDropError>(PanicOnDropError))
            })),
            _ => unreachable!(),
        };
        let payload = result.expect_err("non-catching double panic must resume original panic");
        if phase == PanicPhase::SecondConditionCheck {
            assert_eq!(payload.downcast_ref::<&str>(), Some(&"original second check"));
        }
        if phase == PanicPhase::LockRelease {
            assert_eq!(payload.downcast_ref::<&str>(), Some(&"lock release panic"));
        }
        assert_eq!(rollbacks.load(Ordering::Relaxed), 1);
    }
    for catching in [false, true] {
        let rollbacks = Arc::new(AtomicUsize::new(0));
        let executor = LifecycleDclExecutor::builder()
            .when(|| true)
            .prepare(|| Ok::<(), io::Error>(()))
            .no_commit()
            .rollback({
                let rollbacks = Arc::clone(&rollbacks);
                move |_, _| {
                    rollbacks.fetch_add(1, Ordering::Relaxed);
                    Ok::<(), io::Error>(())
                }
            })
            .build();
        if catching {
            let outcome = executor.run_catching(&PanickingReleaseLock, || Ok::<PanicOnDrop, io::Error>(PanicOnDrop));
            assert!(
                matches!(outcome, CapturedLifecycleOutcome::ExecutionPanicked { panic, .. } if panic.phase() == PanicPhase::LockRelease)
            );
        } else {
            let payload = match catch_unwind(AssertUnwindSafe(|| {
                executor.run(&PanickingReleaseLock, || Ok::<PanicOnDrop, io::Error>(PanicOnDrop))
            })) {
                Err(payload) => payload,
                Ok(_) => panic!("non-catching lock-release panic should resume"),
            };
            assert_eq!(payload.downcast_ref::<&str>(), Some(&"lock release panic"));
        }
        assert_eq!(rollbacks.load(Ordering::Relaxed), 1);
    }
}

#[test]
fn test_non_catching_locked_panics_rollback_with_original_payload() {
    for phase in [
        PanicPhase::LockAcquisition,
        PanicPhase::SecondConditionCheck,
        PanicPhase::LockRelease,
    ] {
        let rollback_phase = Arc::new(Mutex::new(None));
        let checks = Arc::new(AtomicUsize::new(0));
        let lock = Arc::new(Mutex::new(()));
        let executor = LifecycleDclExecutor::builder()
            .when({
                let checks = Arc::clone(&checks);
                move || match phase {
                    PanicPhase::SecondConditionCheck if checks.fetch_add(1, Ordering::Relaxed) > 0 => {
                        panic!("original second check")
                    }
                    _ => true,
                }
            })
            .prepare(|| Ok::<(), io::Error>(()))
            .no_commit()
            .rollback({
                let rollback_phase = Arc::clone(&rollback_phase);
                let lock = Arc::clone(&lock);
                move |_, cause| {
                    if let RollbackCause::Panicked(info) = cause {
                        assert_eq!(info.phase(), phase);
                        *rollback_phase.lock().unwrap() = Some(info.phase());
                        if matches!(phase, PanicPhase::LockAcquisition | PanicPhase::SecondConditionCheck) {
                            assert!(lock.is_poisoned());
                            assert!(matches!(lock.try_lock(), Err(std::sync::TryLockError::Poisoned(_))));
                        }
                    }
                    Ok::<(), io::Error>(())
                }
            })
            .build();
        let result = match phase {
            PanicPhase::LockAcquisition => {
                let _ = catch_unwind(AssertUnwindSafe(|| {
                    let _guard = lock.lock().unwrap();
                    panic!("poison source");
                }));
                catch_unwind(AssertUnwindSafe(|| executor.run(&lock, || Ok::<(), io::Error>(()))))
            }
            PanicPhase::SecondConditionCheck => {
                catch_unwind(AssertUnwindSafe(|| executor.run(&lock, || Ok::<(), io::Error>(()))))
            }
            PanicPhase::LockRelease => catch_unwind(AssertUnwindSafe(|| {
                executor.run(&PanickingReleaseLock, || Ok::<(), io::Error>(()))
            })),
            _ => unreachable!(),
        };
        let payload = result.expect_err("locked panic should propagate");
        if phase == PanicPhase::LockAcquisition {
            assert!(
                payload
                    .downcast_ref::<String>()
                    .is_some_and(|message| message.contains("PoisonError"))
            );
            assert!(lock.is_poisoned());
        }
        if phase == PanicPhase::SecondConditionCheck {
            assert_eq!(payload.downcast_ref::<&str>(), Some(&"original second check"));
        }
        if phase == PanicPhase::LockRelease {
            assert_eq!(payload.downcast_ref::<&str>(), Some(&"lock release panic"));
        }
        assert_eq!(*rollback_phase.lock().unwrap(), Some(phase));
    }
}

#[test]
fn test_non_catching_second_rejection_cleanup_panic_rolls_back_in_subprocess() {
    run_test_in_subprocess(
        "double_checked::lifecycle_dcl_executor_tests::test_non_catching_second_rejection_cleanup_panic_rolls_back_in_subprocess",
        Duration::from_secs(30),
        || {
            let checks = Arc::new(AtomicUsize::new(0));
            let rollback_phase = Arc::new(Mutex::new(None));
            let executor = LifecycleDclExecutor::builder().when({ let checks = Arc::clone(&checks); move || checks.fetch_add(1, Ordering::Relaxed) == 0 })
                .prepare(|| Ok::<(), io::Error>(())).no_commit()
                .rollback({ let phase = Arc::clone(&rollback_phase); move |_, cause| { if let RollbackCause::Panicked(info) = cause { *phase.lock().unwrap() = Some(info.phase()); } Ok::<(), io::Error>(()) }}).build();
            let lock = Mutex::new(());
            let captured = PanicOnDrop;
            let payload = catch_unwind(AssertUnwindSafe(|| executor.run(&lock, move || { let _ = &captured; Ok::<(), io::Error>(()) })))
                .expect_err("cleanup panic should resume");
            assert_eq!(payload.downcast_ref::<&str>(), Some(&"secondary token drop panic"));
            assert_eq!(*rollback_phase.lock().unwrap(), Some(PanicPhase::TaskCleanup));
            assert!(lock.lock().is_ok(), "cleanup panic should leave the lock released");
        },
    ).expect("second-rejection cleanup panic must not abort");
}

/// Verifies a rollback error cannot replace the original locked-phase panic
/// when panic capture is disabled.
#[test]
fn test_run_uncaptured_task_panic_outranks_rollback_error() {
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<(), io::Error>(()))
        .no_commit()
        .rollback(|_, _| Err::<(), _>(io::Error::other("secondary rollback error")))
        .build();

    let panic_result = catch_unwind(AssertUnwindSafe(|| {
        let _: LifecycleOutcome<(), io::Error, io::Error> =
            executor.run(&Mutex::new(()), || panic!("original task panic"));
    }));

    let payload = panic_result.expect_err("task panic should resume unwinding");
    assert_eq!(payload.downcast_ref::<&str>(), Some(&"original task panic"));
}

/// Verifies discarding a rollback error whose destructor panics cannot abort
/// the process while the original task panic is resumed.
#[test]
fn test_run_uncaptured_task_panic_outranks_rollback_error_drop_panic() {
    run_test_in_subprocess(
        "double_checked::lifecycle_dcl_executor_tests::test_run_uncaptured_task_panic_outranks_rollback_error_drop_panic",
        Duration::from_secs(30),
        test_uncaptured_task_panic_with_panicking_rollback_error_drop_child,
    )
    .expect("rollback error drop panic scenario must finish successfully");
}

/// Reproduces the rollback-error destructor panic in the bounded child process.
fn test_uncaptured_task_panic_with_panicking_rollback_error_drop_child() {
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<(), PanicOnDropRollbackError>(()))
        .no_commit()
        .rollback(|_, _| Err::<(), _>(PanicOnDropRollbackError))
        .build();

    let panic_result = catch_unwind(AssertUnwindSafe(|| {
        let _: LifecycleOutcome<(), io::Error, PanicOnDropRollbackError> =
            executor.run(&Mutex::new(()), || panic!("original task panic"));
    }));

    let payload = panic_result.expect_err("task panic should resume unwinding");
    assert_eq!(payload.downcast_ref::<&str>(), Some(&"original task panic"));
}

/// Verifies a secondary rollback panic cannot replace the original locked
/// phase panic when panic capture is disabled.
#[test]
fn test_run_uncaptured_task_panic_outranks_rollback_panic() {
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<(), io::Error>(()))
        .no_commit()
        .rollback(|_, _| -> Result<(), io::Error> { panic!("secondary rollback panic") })
        .build();

    let panic_result = catch_unwind(AssertUnwindSafe(|| {
        let _: LifecycleOutcome<(), io::Error, io::Error> =
            executor.run(&Mutex::new(()), || panic!("original task panic"));
    }));

    let payload = panic_result.expect_err("task panic should resume unwinding");
    assert_eq!(payload.downcast_ref::<&str>(), Some(&"original task panic"));
}

/// Verifies a rollback panic payload whose destructor also panics cannot
/// replace the original locked-phase panic.
#[test]
fn test_run_uncaptured_task_panic_outranks_panicking_rollback_payload_drop() {
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<(), io::Error>(()))
        .no_commit()
        .rollback(|_, _| -> Result<(), io::Error> { std::panic::panic_any(PanicOnDrop) })
        .build();

    let panic_result = catch_unwind(AssertUnwindSafe(|| {
        let _: LifecycleOutcome<(), io::Error, io::Error> =
            executor.run(&Mutex::new(()), || panic!("original task panic"));
    }));

    let payload = panic_result.expect_err("task panic should resume unwinding");
    assert_eq!(payload.downcast_ref::<&str>(), Some(&"original task panic"));
}

/// Verifies an uncaptured initial predicate panic propagates before prepare.
#[test]
fn test_run_uncaptured_initial_predicate_panic_propagates() {
    let prepare_calls = Arc::new(AtomicUsize::new(0));
    let executor = LifecycleDclExecutor::builder()
        .when(|| panic!("initial predicate panic"))
        .prepare({
            let prepare_calls = Arc::clone(&prepare_calls);
            move || {
                prepare_calls.fetch_add(1, Ordering::Relaxed);
                Ok::<(), io::Error>(())
            }
        })
        .no_commit()
        .rollback(|_, _| Ok::<(), io::Error>(()))
        .build();

    let panic_result = catch_unwind(AssertUnwindSafe(|| {
        let _report = executor.run(&Mutex::new(()), || Ok::<(), io::Error>(()));
    }));

    let payload = panic_result.expect_err("initial predicate panic should propagate");
    assert_eq!(payload.downcast_ref::<&str>(), Some(&"initial predicate panic"));
    assert_eq!(prepare_calls.load(Ordering::Relaxed), 0);
}

/// Verifies an uncaptured prepare panic propagates without rollback because no
/// token exists.
#[test]
fn test_run_uncaptured_prepare_panic_propagates_without_rollback() {
    let rollback_calls = Arc::new(AtomicUsize::new(0));
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| -> Result<(), io::Error> { panic!("prepare panic") })
        .no_commit()
        .rollback({
            let rollback_calls = Arc::clone(&rollback_calls);
            move |_, _| {
                rollback_calls.fetch_add(1, Ordering::Relaxed);
                Ok::<(), io::Error>(())
            }
        })
        .build();

    let panic_result = catch_unwind(AssertUnwindSafe(|| {
        let _report = executor.run(&Mutex::new(()), || Ok::<(), io::Error>(()));
    }));

    let payload = panic_result.expect_err("prepare panic should propagate");
    assert_eq!(payload.downcast_ref::<&str>(), Some(&"prepare panic"));
    assert_eq!(rollback_calls.load(Ordering::Relaxed), 0);
}

/// Verifies an uncaptured commit panic propagates only after task success and
/// lock release.
#[test]
fn test_run_uncaptured_commit_panic_propagates() {
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<(), io::Error>(()))
        .commit(|_| -> Result<(), io::Error> { panic!("commit panic") })
        .no_rollback()
        .build();

    let panic_result = catch_unwind(AssertUnwindSafe(|| {
        let _report = executor.run(&Mutex::new(()), || Ok::<(), io::Error>(()));
    }));

    let payload = panic_result.expect_err("commit panic should propagate");
    assert_eq!(payload.downcast_ref::<&str>(), Some(&"commit panic"));
}

/// Verifies an uncaptured ordinary rollback panic propagates when no earlier
/// locked-phase panic exists.
#[test]
fn test_run_uncaptured_ordinary_rollback_panic_propagates() {
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<(), io::Error>(()))
        .no_commit()
        .rollback(|_, _| -> Result<(), io::Error> { panic!("rollback panic") })
        .build();

    let panic_result = catch_unwind(AssertUnwindSafe(|| {
        let _report = executor.run(&Mutex::new(()), || Err::<(), _>(io::Error::other("task failed")));
    }));

    let payload = panic_result.expect_err("rollback panic should propagate");
    assert_eq!(payload.downcast_ref::<&str>(), Some(&"rollback panic"));
}

/// Verifies a no-rollback lifecycle still resumes the original locked-phase
/// panic after consuming its token.
#[test]
fn test_run_uncaptured_task_panic_without_rollback_resumes_original() {
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<(), io::Error>(()))
        .commit(|_| Ok::<(), io::Error>(()))
        .no_rollback()
        .build();

    let panic_result = catch_unwind(AssertUnwindSafe(|| {
        let _: LifecycleOutcome<(), io::Error, io::Error> =
            executor.run(&Mutex::new(()), || panic!("original task panic"));
    }));

    let payload = panic_result.expect_err("task panic should resume unwinding");
    assert_eq!(payload.downcast_ref::<&str>(), Some(&"original task panic"));
}

/// Verifies a token destructor panic cannot replace the original locked-phase
/// panic when no rollback callback is configured.
#[test]
fn test_run_uncaptured_task_panic_outranks_token_drop_panic_without_rollback() {
    let executor = LifecycleDclExecutor::builder()
        .when(|| true)
        .prepare(|| Ok::<PanicOnDrop, io::Error>(PanicOnDrop))
        .commit(|_| Ok::<(), io::Error>(()))
        .no_rollback()
        .build();

    let panic_result = catch_unwind(AssertUnwindSafe(|| {
        let _: LifecycleOutcome<(), io::Error, io::Error> =
            executor.run(&Mutex::new(()), || panic!("original task panic"));
    }));

    let payload = panic_result.expect_err("task panic should resume unwinding");
    assert_eq!(payload.downcast_ref::<&str>(), Some(&"original task panic"));
}

/// Verifies concurrent prepare calls retain distinct tokens for commit and
/// rollback.
#[rustfmt::skip]
fn run_concurrent_prepare_tokens_do_not_cross_calls_scenario() {
    let lock = Arc::new(Mutex::new(()));
    let gate = Arc::new(AtomicBool::new(true));
    let prepare_barrier = Arc::new(Barrier::new(2));
    let next_token = Arc::new(AtomicUsize::new(0));
    let committed = Arc::new(Mutex::new(Vec::new()));
    let rolled_back = Arc::new(Mutex::new(Vec::new()));
    let executor = Arc::new(
        LifecycleDclExecutor::builder()
            .when({
                let gate = Arc::clone(&gate);
                move || gate.load(Ordering::Acquire)
            })
            .prepare({
                let prepare_barrier = Arc::clone(&prepare_barrier);
                let next_token = Arc::clone(&next_token);
                move || {
                    let token = next_token.fetch_add(1, Ordering::Relaxed);
                    prepare_barrier.wait();
                    Ok::<usize, io::Error>(token)
                }
            })
            .commit({
                let committed = Arc::clone(&committed);
                move |token| {
                    committed
                        .lock()
                        .expect("commit token mutex should not be poisoned")
                        .push(token);
                    Ok::<(), io::Error>(())
                }
            })
            .rollback({
                let rolled_back = Arc::clone(&rolled_back);
                move |token, _| {
                    rolled_back
                        .lock()
                        .expect("rollback token mutex should not be poisoned")
                        .push(token);
                    Ok::<(), io::Error>(())
                }
            })
            .build(),
    );

    let handles = (0..2)
        .map(|_| {
            let executor = Arc::clone(&executor);
            let gate = Arc::clone(&gate);
            let lock = Arc::clone(&lock);
            thread::spawn(move || {
                executor.run(&lock, || {
                    gate.store(false, Ordering::Release);
                    Ok::<(), io::Error>(())
                })
            })
        })
        .collect::<Vec<_>>();
    for handle in handles {
        let _report = handle.join().expect("worker should not panic");
    }

    let committed = committed.lock().expect("commit token mutex should not be poisoned");
    let rolled_back = rolled_back.lock().expect("rollback token mutex should not be poisoned");
    assert_eq!(committed.len(), 1);
    assert_eq!(rolled_back.len(), 1);
    assert_ne!(committed[0], rolled_back[0]);
    assert_eq!(next_token.load(Ordering::Relaxed), 2);
}

#[test]
fn test_run_concurrent_prepare_tokens_do_not_cross_calls() {
    run_test_in_subprocess(
        "double_checked::lifecycle_dcl_executor_tests::test_run_concurrent_prepare_tokens_do_not_cross_calls",
        Duration::from_secs(30),
        run_concurrent_prepare_tokens_do_not_cross_calls_scenario,
    )
    .expect("concurrent prepare token scenario must finish successfully");
}
