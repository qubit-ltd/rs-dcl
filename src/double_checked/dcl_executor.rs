// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================
//! Reusable basic double-checked lock executor.

use std::fmt;

use qubit_lock::Lock;

use crate::double_checked::ExecutionOutcome;
use crate::double_checked::PanicInfo;
use crate::double_checked::internal::DclCore;
use crate::double_checked::internal::drop_task_catching;

/// Executes arbitrary tasks using the double-checked locking pattern.
///
/// The first predicate call is lock-free. If it succeeds, the executor obtains
/// the supplied lock, evaluates the same predicate again, and runs the task
/// while still holding that lock. The lock's protected data is deliberately
/// not exposed to either the predicate or task.
///
/// The supplied [`Lock`] selects an acquisition mode, not necessarily an
/// exclusive one. Shared modes allow multiple tasks to overlap; exclusive
/// modes serialize the second check and task.
///
/// The executor intentionally does not own a lock or protected data. One
/// common use invokes the same executor with the read and write modes obtained
/// from one RWLock: a reader runs a read-only task under the read mode, while a
/// writer runs a write task under the paired write mode. The two tasks may use
/// different captured data while consulting the same atomic gate. Passing the
/// mode to each [`Self::run`] call preserves this coordination-only role.
///
/// # Examples
///
/// ```
/// use std::sync::Mutex;
///
/// use qubit_dcl::DclExecutor;
/// use qubit_dcl::ExecutionOutcome;
///
/// let lock = Mutex::new(());
/// let executor = DclExecutor::new(|| true);
/// let outcome = executor.run(&lock, || Ok::<u32, ()>(42));
///
/// assert!(matches!(outcome, ExecutionOutcome::Success(42)));
/// ```
#[must_use = "an executor does nothing until run is called"]
pub struct DclExecutor {
    /// Shared predicate.
    core: DclCore,
}

impl DclExecutor {
    /// Creates a reusable executor from a lock-free condition predicate.
    ///
    /// The predicate is stored behind shared ownership so cloned executors can
    /// invoke it concurrently. It must perform an atomic or equivalently
    /// synchronized read and must not acquire the lock supplied to
    /// [`Self::run`].
    ///
    /// # Parameters
    ///
    /// * `predicate` - Thread-safe condition evaluated before and after
    ///   locking.
    ///
    /// # Returns
    ///
    /// A reusable executor sharing the configured predicate across clones.
    ///
    /// # Type Parameters
    ///
    /// * `F` - Thread-safe predicate callback type.
    #[inline]
    pub fn new<F>(predicate: F) -> Self
    where
        F: Fn() -> bool + Send + Sync + 'static,
    {
        Self {
            core: DclCore::new(predicate),
        }
    }
    /// Runs `task` only when both condition checks succeed.
    ///
    /// The first condition check performs no lock operation. The second check
    /// and task run under one RAII guard. That guard may represent shared or
    /// exclusive acquisition.
    ///
    /// This method intentionally accepts [`Lock`] rather than
    /// [`qubit_lock::ExclusiveLock`]. It uses the same execution algorithm for
    /// every supplied acquisition mode and cannot determine whether `task` is
    /// read-only. When a shared mode is supplied, upholding the read-only
    /// contract is the caller's responsibility; Rust's type system does not
    /// enforce it. Separate shared and exclusive entry-point names would not
    /// strengthen that guarantee because the executor cannot inspect the
    /// closure's effects; accepting [`Lock`] keeps the choice of acquisition
    /// mode explicit without implying otherwise.
    ///
    /// A shared mode is valid when the task is read-only with respect to the
    /// protected protocol, every conflicting writer uses the paired exclusive
    /// mode of the same underlying lock, and the caller does not require
    /// at-most-once task execution. Multiple shared-mode invocations may pass
    /// the second check and run their tasks concurrently.
    ///
    /// A task that changes the gate or protected state, or otherwise requires
    /// serialized or at-most-once execution, must receive a lock mode
    /// implementing [`qubit_lock::ExclusiveLock`] or use a separate uniqueness
    /// mechanism such as compare-and-exchange.
    ///
    /// The same executor may be called concurrently with read and write modes
    /// from one RWLock. Correctness depends on those modes sharing the same
    /// underlying lock, not on the tasks accessing the same data: a read-only
    /// task and a write task may capture different objects while sharing the
    /// predicate's state variable.
    ///
    /// # Parameters
    ///
    /// * `lock` - Generic synchronous lock used for this invocation.
    /// * `task` - One-shot task executed inside the lock after the second
    ///   check.
    ///
    /// # Type Parameters
    ///
    /// * `L` - Lock type used for the protected phase.
    /// * `R` - Successful task result type.
    /// * `E` - Task error type.
    /// * `F` - One-shot task callback type.
    ///
    /// # Returns
    ///
    /// A structured condition, task, or failure outcome.
    ///
    /// # Errors
    ///
    /// A task error is preserved in [`ExecutionOutcome::TaskFailed`]. This
    /// method does not collapse or transform it.
    ///
    /// # Panics
    ///
    /// Propagates panics from the predicate, lock implementation, and task.
    ///
    /// # Synchronization
    ///
    /// The predicate must read an atomic or equivalently synchronized gate.
    /// Use an Acquire load paired with Release stores unless the application
    /// requires stronger ordering.
    ///
    /// # Locking
    ///
    /// The first predicate call does not acquire `lock`. The second call and
    /// `task` share one guard from the supplied acquisition mode. The predicate
    /// must not acquire the same underlying lock.
    ///
    /// With a shared/read mode, the task must remain read-only relative to the
    /// protected protocol and all conflicting updates must acquire the paired
    /// write mode. With an exclusive mode, the task may update its captured
    /// gate directly; later or external conflicting updates must acquire the
    /// same underlying lock.
    #[inline]
    pub fn run<L, R, E, F>(&self, lock: &L, task: F) -> ExecutionOutcome<R, E>
    where
        L: Lock + ?Sized,
        F: FnOnce() -> Result<R, E>,
    {
        if !self.core.check_initial() {
            return ExecutionOutcome::ConditionNotMet;
        }
        self.core.execute_locked(lock, task).into_outcome()
    }

    /// Runs `task` with panic capture enabled.
    ///
    /// Panic boundaries include the initial predicate, task cleanup when an
    /// initial check rejects or panics, lock acquisition, the second
    /// predicate, task execution, and guard drop. Any failure or panic before
    /// the task starts (initial predicate, lock acquisition, second
    /// predicate, or lock release) takes precedence over a panic while
    /// dropping the unstarted task. A lock-release panic also takes
    /// precedence over a panic while dropping the task outcome. An initial
    /// predicate panic remains the reported panic if dropping the skipped
    /// task also panics.
    /// Cleanup after an ordinary initial or second-condition rejection is
    /// reported as [`crate::double_checked::PanicPhase::TaskCleanup`]. Cleanup
    /// after second-condition rejection runs after the lock guard is released.
    ///
    /// Capture requires unwinding; `panic=abort` and panic hooks that abort
    /// cannot produce a result. Capturing a panic does not undo side effects,
    /// cover panics from dropping returned values after this method returns,
    /// or guarantee recovery from a second panic during an active unwind.
    ///
    /// # Parameters
    ///
    /// * `lock` - Generic synchronous lock used for this invocation.
    /// * `task` - One-shot task executed inside the lock after the second
    ///   check.
    ///
    /// # Type Parameters
    ///
    /// * `L` - Lock type used for the protected phase.
    /// * `R` - Successful task result type.
    /// * `E` - Task error type.
    /// * `F` - One-shot task callback type.
    ///
    /// # Returns
    ///
    /// `Ok` with an execution outcome when no panic occurs, or `Err` with
    /// panic metadata when one is captured.
    ///
    /// # Errors
    ///
    /// Returns [`Err`] when the predicate, skipped task cleanup, lock
    /// implementation, task, or lock guard release panics. Task errors remain
    /// in
    /// [`ExecutionOutcome::TaskFailed`].
    pub fn run_catching<L, R, E, F>(&self, lock: &L, task: F) -> Result<ExecutionOutcome<R, E>, PanicInfo>
    where
        L: Lock + ?Sized,
        F: FnOnce() -> Result<R, E>,
    {
        match self.core.check_initial_catching() {
            Ok(true) => {}
            Ok(false) => {
                drop_task_catching(task)?;
                return Ok(ExecutionOutcome::ConditionNotMet);
            }
            Err(panic) => {
                drop(drop_task_catching(task));
                return Err(panic);
            }
        }

        match self.core.execute_locked_catching(lock, task) {
            Ok(locked) => Ok(locked.into_outcome()),
            Err(panic) => Err(panic),
        }
    }
}

impl Clone for DclExecutor {
    /// Shares the predicate configuration.
    #[inline]
    fn clone(&self) -> Self {
        Self {
            core: self.core.clone(),
        }
    }
}

/// Implements [`fmt::Debug`] for [`DclExecutor`].
impl fmt::Debug for DclExecutor {
    /// Formats the executor without exposing its predicate implementation.
    ///
    /// # Parameters
    ///
    /// * `formatter` - Destination formatter that receives the debug
    ///   representation.
    ///
    /// # Errors
    ///
    /// Returns the formatter error if writing the representation fails.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("DclExecutor").finish_non_exhaustive()
    }
}
