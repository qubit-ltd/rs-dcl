// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================
//! Tests for the basic double-checked lock executor.

use std::io;
use std::panic::AssertUnwindSafe;
use std::panic::catch_unwind;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

#[cfg(feature = "parking-lot")]
use parking_lot::Mutex as ParkingLotMutex;
use qubit_dcl::DclExecutor;
use qubit_dcl::ExecutionOutcome;
use qubit_dcl::PanicPhase;

use crate::support::CountingLock;
use crate::support::NoopLock;
use crate::support::PanicOnDrop;
use crate::support::PanickingReleaseLock;
use crate::support::run_test_in_subprocess;

#[derive(Debug)]
struct PanicOnDropError;
impl std::fmt::Display for PanicOnDropError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("panicking task error")
    }
}
impl std::error::Error for PanicOnDropError {}
impl Drop for PanicOnDropError {
    fn drop(&mut self) {
        panic!("task error drop panic");
    }
}

/// Common task signature used to merge generic coverage across executor modes.
type CoverageTask = fn() -> Result<(), io::Error>;

fn coverage_second_check_false() -> bool {
    static CHECKS: AtomicUsize = AtomicUsize::new(0);
    CHECKS.fetch_add(1, Ordering::Relaxed) == 0
}
fn coverage_task_failed() -> Result<(), io::Error> {
    Err(io::Error::other("coverage task failed"))
}

/// Verifies the direct constructor stores a reusable predicate.
#[test]
fn test_new_accepts_predicate() {
    let executor = DclExecutor::new(|| true);

    let outcome = executor.run(&std::sync::Mutex::new(()), || Ok::<u32, io::Error>(7));

    assert!(matches!(outcome, ExecutionOutcome::Success(7)));
}

/// Completes successfully for the generic coverage matrix.
fn successful_coverage_task() -> Result<(), io::Error> {
    Ok(())
}

/// Panics for the generic coverage matrix.
fn panicking_coverage_task() -> Result<(), io::Error> {
    panic!("coverage task panic")
}

/// Exercises capturing and non-capturing paths through one `run` closure type.
#[test]
fn test_run_covers_propagating_and_catching_panic_paths() {
    let lock = NoopLock;
    let successful_task = successful_coverage_task as CoverageTask;
    let panicking_task = panicking_coverage_task as CoverageTask;

    let propagate_false = DclExecutor::new(|| false);
    assert!(matches!(
        propagate_false.run(&lock, successful_task),
        ExecutionOutcome::ConditionNotMet
    ));

    let catch_initial_panic = DclExecutor::new(|| panic!("coverage initial panic"));
    assert!(matches!(
        catch_initial_panic.run_catching(&lock, successful_task),
        Err(panic) if panic.phase() == PanicPhase::InitialConditionCheck
    ));

    let catch_task = DclExecutor::new(|| true);
    assert!(matches!(
        catch_task.run(&lock, successful_task),
        ExecutionOutcome::Success(())
    ));
    assert!(matches!(
        catch_task.run_catching(&lock, panicking_task),
        Err(panic) if panic.phase() == PanicPhase::Task
    ));
    assert!(matches!(
        catch_task.run_catching(&lock, coverage_task_failed as CoverageTask),
        Ok(ExecutionOutcome::TaskFailed(_))
    ));
    assert!(matches!(
        DclExecutor::new(coverage_second_check_false).run_catching(&lock, successful_task),
        Ok(ExecutionOutcome::ConditionNotMet)
    ));

    let propagate_true = DclExecutor::new(|| true);
    assert!(matches!(
        propagate_true.run(&lock, successful_task),
        ExecutionOutcome::Success(())
    ));
}

/// Verifies the fast failure path performs no lock operation.
#[test]
fn test_run_initial_false_skips_lock_and_task() {
    let lock = CountingLock::new();
    let task_calls = AtomicUsize::new(0);
    let executor = DclExecutor::new(|| false);

    let outcome = executor.run(&lock, || {
        task_calls.fetch_add(1, Ordering::Relaxed);
        Ok::<(), io::Error>(())
    });

    assert!(matches!(outcome, ExecutionOutcome::ConditionNotMet));
    assert_eq!(lock.calls(), 0);
    assert_eq!(task_calls.load(Ordering::Relaxed), 0);
}

/// Verifies a captured initial-false fast path stays non-destructive.
#[test]
fn test_run_catching_initial_false_skips_lock_and_task() {
    let lock = CountingLock::new();
    let task_calls = AtomicUsize::new(0);
    let executor = DclExecutor::new(|| false);

    assert!(matches!(
        executor.run_catching(&lock, || {
            task_calls.fetch_add(1, Ordering::Relaxed);
            Ok::<(), io::Error>(())
        }),
        Ok(ExecutionOutcome::ConditionNotMet)
    ));
    assert_eq!(lock.calls(), 0);
    assert_eq!(task_calls.load(Ordering::Relaxed), 0);
}

/// Verifies a panic while dropping a skipped task is captured on initial false.
#[test]
fn test_run_catching_captures_initial_false_task_cleanup_panic() {
    let captured = PanicOnDrop;
    let outcome = DclExecutor::new(|| false).run_catching(&std::sync::Mutex::new(()), move || {
        drop(captured);
        Ok::<(), io::Error>(())
    });

    let panic = outcome.expect_err("task cleanup panic must be captured");
    assert_eq!(panic.phase(), PanicPhase::TaskCleanup);
}

/// Verifies an initial predicate panic takes priority over skipped task
/// cleanup.
#[test]
fn test_run_catching_preserves_initial_panic_over_task_cleanup_panic() {
    let captured = PanicOnDrop;
    let outcome =
        DclExecutor::new(|| panic!("original predicate panic")).run_catching(&std::sync::Mutex::new(()), move || {
            drop(captured);
            Ok::<(), io::Error>(())
        });

    let panic = outcome.expect_err("predicate panic must be preserved");
    assert_eq!(panic.phase(), PanicPhase::InitialConditionCheck);
    assert_eq!(panic.message(), Some("original predicate panic"));
}

/// Verifies a normally skipped task is destroyed exactly once.
#[test]
fn test_run_catching_drops_skipped_task_once() {
    struct CountDrop(Arc<AtomicUsize>);
    impl Drop for CountDrop {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    let drops = Arc::new(AtomicUsize::new(0));
    let captured = CountDrop(Arc::clone(&drops));
    let outcome = DclExecutor::new(|| false).run_catching(&std::sync::Mutex::new(()), move || {
        drop(captured);
        Ok::<(), io::Error>(())
    });

    assert!(matches!(outcome, Ok(ExecutionOutcome::ConditionNotMet)));
    assert_eq!(drops.load(Ordering::Relaxed), 1);
}

/// Verifies a failed second check prevents task execution after one lock call.
#[test]
fn test_run_second_false_skips_task_after_locking() {
    let lock = CountingLock::new();
    let checks = Arc::new(AtomicUsize::new(0));
    let task_calls = AtomicUsize::new(0);
    let executor = DclExecutor::new({
        let checks = Arc::clone(&checks);
        move || checks.fetch_add(1, Ordering::Relaxed) == 0
    });

    let outcome = executor.run(&lock, || {
        task_calls.fetch_add(1, Ordering::Relaxed);
        Ok::<(), io::Error>(())
    });

    assert!(matches!(outcome, ExecutionOutcome::ConditionNotMet));
    assert_eq!(checks.load(Ordering::Relaxed), 2);
    assert_eq!(lock.calls(), 1);
    assert_eq!(task_calls.load(Ordering::Relaxed), 0);
}

/// Verifies a successful task runs once under the lock and preserves its
/// return value.
#[test]
fn test_run_two_true_checks_preserves_success() {
    let lock = CountingLock::new();
    let checks = Arc::new(AtomicUsize::new(0));
    let task_calls = AtomicUsize::new(0);
    let executor = DclExecutor::new({
        let checks = Arc::clone(&checks);
        move || {
            checks.fetch_add(1, Ordering::Relaxed);
            true
        }
    });

    let outcome = executor.run(&lock, || {
        task_calls.fetch_add(1, Ordering::Relaxed);
        Ok::<u32, io::Error>(42)
    });

    assert!(matches!(outcome, ExecutionOutcome::Success(42)));
    assert_eq!(checks.load(Ordering::Relaxed), 2);
    assert_eq!(lock.calls(), 1);
    assert_eq!(task_calls.load(Ordering::Relaxed), 1);
}

/// Verifies a task error remains owned and unchanged.
#[test]
fn test_run_preserves_task_error() {
    let executor = DclExecutor::new(|| true);

    let outcome = executor.run(&Mutex::new(()), || Err::<(), _>(io::Error::other("task failed")));

    match outcome {
        ExecutionOutcome::TaskFailed(error) => {
            assert_eq!(error.to_string(), "task failed");
        }
        _ => panic!("expected task failure"),
    }
}

/// Verifies panic-aware execution preserves a successful task outcome.
#[test]
fn test_run_catching_preserves_success() {
    let executor = DclExecutor::new(|| true);

    let outcome = executor.run_catching(&Mutex::new(()), || Ok::<u32, io::Error>(7));

    assert!(matches!(outcome, Ok(ExecutionOutcome::Success(7))));
}

#[test]
fn test_run_catching_reports_task_error_and_second_check_rejection() {
    let task_error =
        DclExecutor::new(|| true).run_catching(&Mutex::new(()), || Err::<(), _>(io::Error::other("task error")));
    assert!(matches!(task_error, Ok(ExecutionOutcome::TaskFailed(error)) if error.to_string() == "task error"));
    let checks = Arc::new(AtomicUsize::new(0));
    let reject_second = DclExecutor::new({
        let checks = Arc::clone(&checks);
        move || checks.fetch_add(1, Ordering::Relaxed) == 0
    });
    assert!(matches!(
        reject_second.run_catching(&Mutex::new(()), || Ok::<(), io::Error>(())),
        Ok(ExecutionOutcome::ConditionNotMet)
    ));
    assert_eq!(checks.load(Ordering::Relaxed), 2);
}

#[test]
fn test_run_catching_primary_predicate_panic_contains_discarded_panicking_payload() {
    struct Cleanup;
    impl Drop for Cleanup {
        fn drop(&mut self) {
            std::panic::panic_any(PanicOnDrop);
        }
    }
    let captured = Cleanup;
    let outer = catch_unwind(AssertUnwindSafe(|| {
        DclExecutor::new(|| panic!("primary predicate")).run_catching(&Mutex::new(()), move || {
            drop(captured);
            Ok::<(), io::Error>(())
        })
    }));
    let outcome = outer.expect("secondary panic payload destructor must be contained");
    assert!(
        matches!(outcome, Err(info) if info.phase() == PanicPhase::InitialConditionCheck && info.message() == Some("primary predicate"))
    );
}

/// Verifies panic capture classifies the initial condition check.
#[test]
fn test_run_captures_initial_condition_panic() {
    let executor = DclExecutor::new(|| panic!("initial check"));

    let outcome = executor.run_catching(&Mutex::new(()), || Ok::<(), io::Error>(()));

    assert!(matches!(
        outcome,
        Err(panic) if panic.phase() == PanicPhase::InitialConditionCheck
            && panic.message() == Some("initial check")
    ));
}

/// Verifies panic capture classifies the second condition check.
#[test]
fn test_run_captures_second_condition_panic() {
    let checks = Arc::new(AtomicUsize::new(0));
    let executor = DclExecutor::new({
        let checks = Arc::clone(&checks);
        move || {
            if checks.fetch_add(1, Ordering::Relaxed) == 0 {
                true
            } else {
                panic!("second check")
            }
        }
    });

    let outcome = executor.run_catching(&Mutex::new(()), || Ok::<(), io::Error>(()));

    assert!(matches!(
        outcome,
        Err(panic) if panic.phase() == PanicPhase::SecondConditionCheck
            && panic.message() == Some("second check")
    ));
}

/// Verifies panic capture classifies a task panic after the second check.
#[test]
fn test_run_captures_task_panic() {
    let executor = DclExecutor::new(|| true);

    let outcome: Result<ExecutionOutcome<(), io::Error>, _> =
        executor.run_catching(&Mutex::new(()), || panic!("task panic"));

    assert!(matches!(
        outcome,
        Err(panic) if panic.phase() == PanicPhase::Task && panic.message() == Some("task panic")
    ));
}

/// Verifies a captured task unwind still poisons the underlying standard
/// mutex before it is converted into an outcome.
#[test]
fn test_captured_task_panic_preserves_standard_mutex_poisoning() {
    let lock = std::sync::Mutex::new(());
    let executor = DclExecutor::new(|| true);

    let first: Result<ExecutionOutcome<(), io::Error>, _> =
        executor.run_catching(&lock, || panic!("poison standard mutex"));
    assert!(matches!(
        first,
        Err(panic) if panic.phase() == PanicPhase::Task
    ));

    let second = executor.run_catching(&lock, || Ok::<u32, io::Error>(7));
    assert!(matches!(
        second,
        Err(panic) if panic.phase() == PanicPhase::LockAcquisition
    ));
}

/// Verifies a captured task unwind does not add poisoning to a parking-lot
/// mutex.
#[cfg(feature = "parking-lot")]
#[test]
fn test_captured_task_panic_preserves_parking_lot_non_poisoning() {
    let lock = ParkingLotMutex::new(());
    let executor = DclExecutor::new(|| true);

    let first: Result<ExecutionOutcome<(), io::Error>, _> =
        executor.run_catching(&lock, || panic!("parking-lot task panic"));
    assert!(matches!(
        first,
        Err(panic) if panic.phase() == PanicPhase::Task
    ));

    let second = executor.run(&lock, || Ok::<u32, io::Error>(7));
    assert!(matches!(second, ExecutionOutcome::Success(7)));
}

/// Verifies a poisoned lock is classified as a lock-acquisition panic when
/// captured.
#[test]
fn test_run_captures_lock_acquisition_panic() {
    let lock = std::sync::Mutex::new(());
    let poison_result = catch_unwind(AssertUnwindSafe(|| {
        let _guard = std::sync::Mutex::lock(&lock).unwrap();
        panic!("poison lock");
    }));
    assert!(poison_result.is_err());
    let executor = DclExecutor::new(|| true);

    let outcome = executor.run_catching(&lock, || Ok::<(), io::Error>(()));

    assert!(matches!(
        outcome,
        Err(panic) if panic.phase() == PanicPhase::LockAcquisition
    ));
}

/// Verifies a guard-drop panic is classified as lock release rather than task
/// execution.
#[test]
fn test_run_captures_lock_release_panic() {
    let executor = DclExecutor::new(|| true);

    let outcome = executor.run_catching(&PanickingReleaseLock, || Ok::<u32, io::Error>(7));

    assert!(matches!(
        outcome,
        Err(panic) if panic.phase() == PanicPhase::LockRelease
            && panic.message() == Some("lock release panic")
    ));
}

#[test]
fn test_lock_release_panic_with_panicking_result_does_not_abort() {
    run_test_in_subprocess(
        "double_checked::dcl_executor_tests::test_lock_release_panic_with_panicking_result_does_not_abort",
        Duration::from_secs(30),
        || {
            let result = DclExecutor::new(|| true).run_catching(&PanickingReleaseLock, || {
                Ok::<PanicOnDrop, io::Error>(PanicOnDrop)
            });
            assert!(matches!(result, Err(info) if info.phase() == PanicPhase::LockRelease && info.message() == Some("lock release panic")));
        },
    ).expect("secondary result destructor panic must not abort child");
}

#[test]
fn test_catching_locked_panics_with_panicking_task_are_contained() {
    run_test_in_subprocess(
        "double_checked::dcl_executor_tests::test_catching_locked_panics_with_panicking_task_are_contained",
        Duration::from_secs(30),
        || {
            for phase in [
                PanicPhase::LockAcquisition,
                PanicPhase::SecondConditionCheck,
                PanicPhase::LockRelease,
            ] {
                let checks = Arc::new(AtomicUsize::new(0));
                let executor = DclExecutor::new({
                    let checks = Arc::clone(&checks);
                    move || match phase {
                        PanicPhase::SecondConditionCheck if checks.fetch_add(1, Ordering::Relaxed) > 0 => {
                            panic!("primary second check")
                        }
                        _ => true,
                    }
                });
                let poisoned = Mutex::new(());
                let result = match phase {
                    PanicPhase::LockAcquisition => {
                        let _ = catch_unwind(AssertUnwindSafe(|| {
                            let _guard = poisoned.lock().unwrap();
                            panic!("poison source");
                        }));
                        {
                            let capture = PanicOnDrop;
                            executor.run_catching(&poisoned, move || {
                                let _ = &capture;
                                Ok::<(), io::Error>(())
                            })
                        }
                    }
                    PanicPhase::SecondConditionCheck => {
                        let capture = PanicOnDrop;
                        executor.run_catching(&NoopLock, move || {
                            let _ = &capture;
                            Ok::<(), io::Error>(())
                        })
                    }
                    PanicPhase::LockRelease => {
                        let capture = PanicOnDrop;
                        let checks = Arc::new(AtomicUsize::new(0));
                        let executor = DclExecutor::new({
                            let checks = Arc::clone(&checks);
                            move || checks.fetch_add(1, Ordering::Relaxed) == 0
                        });
                        let result = executor.run_catching(&PanickingReleaseLock, move || {
                            let _ = &capture;
                            Ok::<(), io::Error>(())
                        });
                        assert!(matches!(&result, Err(info) if info.phase() == PanicPhase::LockRelease && info.message() == Some("lock release panic")));
                        result
                    }
                    _ => unreachable!(),
                };
                assert!(matches!(result, Err(info) if info.phase() == phase));
            }
            let err = DclExecutor::new(|| true)
                .run_catching(&PanickingReleaseLock, || Err::<(), PanicOnDropError>(PanicOnDropError));
            assert!(matches!(err, Err(info) if info.phase() == PanicPhase::LockRelease));
        },
    )
    .expect("DCL secondary cleanup panics must not abort");
}

/// Verifies disabling panic capture resumes unwinding through the caller.
#[test]
fn test_run_propagates_task_panic_without_catching() {
    let executor = DclExecutor::new(|| true);

    let panic_result = catch_unwind(AssertUnwindSafe(|| {
        let _: ExecutionOutcome<(), io::Error> = executor.run(&Mutex::new(()), || panic!("uncaught task panic"));
    }));

    let payload = panic_result.expect_err("task panic should propagate");
    assert_eq!(payload.downcast_ref::<&str>(), Some(&"uncaught task panic"));
}

/// Verifies a built executor can be cloned independently of lock ownership.
#[test]
fn test_clone_shares_configuration_without_owning_lock() {
    let executor = DclExecutor::new(|| true);
    let cloned = executor.clone();

    let outcome = cloned.run(&Mutex::new(()), || Ok::<u32, io::Error>(7));

    assert!(matches!(outcome, ExecutionOutcome::Success(7)));
}
