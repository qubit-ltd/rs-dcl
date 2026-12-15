// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================
//! Reusable lifecycle-aware double-checked lock executor.

use std::error::Error;
use std::fmt;
use std::panic::AssertUnwindSafe;
use std::panic::catch_unwind;
use std::sync::Arc;

use qubit_lock::Lock;

use crate::double_checked::CapturedLifecycleOutcome;
use crate::double_checked::LifecycleDclExecutorBuilder;
use crate::double_checked::LifecycleOutcome;
use crate::double_checked::PanicInfo;
use crate::double_checked::PanicPhase;
use crate::double_checked::RollbackCause;
use crate::double_checked::internal::CapturedRollbackExecution;
use crate::double_checked::internal::DclCore;
use crate::double_checked::internal::LockedExecution;
use crate::double_checked::internal::RollbackExecution;
use crate::double_checked::internal::catch_phase;
use crate::double_checked::internal::drop_task_catching;
use crate::double_checked::internal::finalize_commit;
use crate::double_checked::internal::finalize_commit_catching;
use crate::double_checked::internal::finalize_rollback;
use crate::double_checked::internal::finalize_rollback_catching;

/// Shared prepare callback type used by lifecycle executor clones.
///
/// # Type Parameters
///
/// * `P` - Prepared token type.
/// * `C` - Lifecycle callback error type.
pub(crate) type PrepareCallback<P, C> = Arc<dyn Fn() -> Result<P, C> + Send + Sync + 'static>;

/// Shared commit callback type used by lifecycle executor clones.
///
/// # Type Parameters
///
/// * `P` - Prepared token type.
/// * `C` - Lifecycle callback error type.
pub(crate) type CommitCallback<P, C> = Arc<dyn Fn(P) -> Result<(), C> + Send + Sync + 'static>;

/// Shared rollback callback type used by lifecycle executor clones.
///
/// # Type Parameters
///
/// * `P` - Prepared token type.
/// * `C` - Lifecycle callback error type.
pub(crate) type RollbackCallback<P, C> =
    Arc<dyn for<'a> Fn(P, RollbackCause<'a>) -> Result<(), C> + Send + Sync + 'static>;

/// Executes a DCL task with per-invocation prepare and finalization callbacks.
///
/// Prepare runs after the lock-free check and before lock acquisition. Commit
/// or rollback consumes the token after the executor lock has been released.
///
/// The executor intentionally owns neither a lock nor protected data. The same
/// executor may be invoked with the read and write modes obtained from one
/// RWLock. A read-only task and a write task can operate on different captured
/// data while consulting the same atomic gate; their paired modes on the same
/// underlying lock provide the required coordination. This is why each
/// [`Self::run`] or [`Self::run_with_token`] call supplies its lock mode.
///
/// # Locking and synchronization
///
/// The predicate must read an atomic or equivalently synchronized gate and
/// must not acquire the same underlying lock supplied to this invocation.
/// The second check and task share one guard. Shared/read modes allow tasks
/// to overlap and do not provide at-most-once execution; use them only for
/// tasks that are read-only relative to the coordinated protocol, unless
/// the caller provides an independent uniqueness protocol.
///
/// Tasks that change the gate, consume work, or modify coordinated state
/// require an exclusive mode or an independent uniqueness protocol. An
/// exclusive mode alone does not guarantee at-most-once execution: the
/// application must also update its gate correctly under that protocol.
/// Paired read/write modes must use the same underlying lock, and all
/// conflicting updates, including updates outside this executor, must
/// coordinate through that lock or an equivalent synchronization protocol.
///
/// Prepare runs before lock acquisition, and commit or rollback runs after
/// guard release. These callbacks may overlap with other invocations.
/// Finalization does not extend the task's critical section; callbacks that
/// change the gate or conflicting shared state must provide their own
/// coordination. Panic capture does not change these requirements.
///
/// # Examples
///
/// ```
/// use std::sync::Mutex;
///
/// use qubit_dcl::LifecycleDclExecutor;
/// use qubit_dcl::LifecycleOutcome;
///
/// let lock = Mutex::new(());
/// let executor = LifecycleDclExecutor::builder()
///     .when(|| true)
///     .prepare(|| Ok::<(), ()>(()))
///     .commit(|_| Ok::<(), ()>(()))
///     .no_rollback()
///     .build();
/// let outcome = executor.run(&lock, || Ok::<usize, std::io::Error>(42));
/// assert!(matches!(outcome, LifecycleOutcome::TaskSucceeded { value: 42, .. }));
/// ```
///
/// # Type Parameters
///
/// * `P` - Per-invocation token type produced by `prepare`.
/// * `C` - Error type returned by lifecycle callbacks.
#[must_use = "an executor does nothing until run or run_with_token is called"]
pub struct LifecycleDclExecutor<P, C> {
    /// Shared DCL predicate.
    core: DclCore,
    /// Callback that creates one token for each prepared invocation.
    prepare: PrepareCallback<P, C>,
    /// Optional successful-path finalizer.
    commit: Option<CommitCallback<P, C>>,
    /// Optional unsuccessful-path finalizer.
    rollback: Option<RollbackCallback<P, C>>,
}

impl LifecycleDclExecutor<(), ()> {
    /// Starts building a lifecycle executor.
    ///
    /// # Returns
    ///
    /// A typestate builder requiring a predicate and lifecycle callbacks.
    #[inline]
    pub fn builder() -> LifecycleDclExecutorBuilder {
        LifecycleDclExecutorBuilder::new()
    }
}

impl<P, C> LifecycleDclExecutor<P, C> {
    /// Creates a built lifecycle executor from typestate-validated parts.
    ///
    /// # Parameters
    ///
    /// * `core` - Predicate configuration.
    /// * `prepare` - Per-invocation token producer.
    /// * `commit` - Optional successful-path finalizer.
    /// * `rollback` - Optional unsuccessful-path finalizer.
    ///
    /// # Type Parameters
    ///
    /// * `P` - Per-invocation token type.
    /// * `C` - Lifecycle callback error type.
    ///
    /// # Returns
    ///
    /// A reusable lifecycle executor.
    #[inline]
    pub(crate) fn from_parts(
        core: DclCore,
        prepare: PrepareCallback<P, C>,
        commit: Option<CommitCallback<P, C>>,
        rollback: Option<RollbackCallback<P, C>>,
    ) -> Self {
        Self {
            core,
            prepare,
            commit,
            rollback,
        }
    }
    /// Runs a task that does not need direct access to the prepare token.
    ///
    /// # Parameters
    ///
    /// * `lock` - Generic synchronous lock used for this invocation.
    /// * `task` - One-shot task executed inside the lock after the second
    ///   check.
    ///
    /// See the locking and synchronization contract on
    /// [LifecycleDclExecutor](crate::LifecycleDclExecutor), including
    /// shared-mode limitations and coordination of callbacks outside the
    /// guard.
    ///
    /// # Type Parameters
    ///
    /// * `L` - Lock type used for the protected phase.
    /// * `R` - Successful task result type.
    /// * `E` - Task error type implementing `Error + Send + Sync + 'static`.
    /// * `F` - One-shot task callback type.
    ///
    /// # Returns
    ///
    /// The single terminal lifecycle outcome.
    ///
    /// # Panics
    ///
    /// Panics from the first condition check, `prepare`, `commit`, and a
    /// normal (non-panic-triggered) `rollback` propagate directly. A panic
    /// during the locked phase (lock acquisition, the second condition check,
    /// task execution, lock release, or unstarted task cleanup after the
    /// second check rejects) triggers rollback with
    /// [`RollbackCause::Panicked`] only while unwinding is enabled
    /// (`panic = "unwind"`); after cleanup, the original panic resumes.
    /// Errors or panics from that panic-triggered rollback, and a panic while
    /// dropping its token, are silently discarded so they cannot replace the
    /// original panic. With `panic = "abort"`, unwind-based rollback does not
    /// run. Use [`Self::run_catching`] or [`Self::run_with_token_catching`]
    /// when both the original panic and rollback outcome must be observed.
    #[inline]
    pub fn run<L, R, E, F>(&self, lock: &L, task: F) -> LifecycleOutcome<R, E, C>
    where
        L: Lock + ?Sized,
        E: Error + Send + Sync + 'static,
        F: FnOnce() -> Result<R, E>,
    {
        self.run_with_token(lock, move |_| task())
    }

    /// Runs a task with direct access to its invocation token.
    ///
    /// The token exists on the invocation stack rather than in shared executor
    /// state. The task runs while the executor guard is held; commit or
    /// rollback later consumes the same token outside that guard.
    ///
    /// See the locking and synchronization contract on
    /// [LifecycleDclExecutor](crate::LifecycleDclExecutor), including
    /// shared-mode limitations and coordination of callbacks outside the
    /// guard.
    ///
    /// # Parameters
    ///
    /// * `lock` - Generic synchronous lock used for this invocation.
    /// * `task` - One-shot task receiving the invocation token by mutable
    ///   reference.
    ///
    /// # Type Parameters
    ///
    /// * `L` - Lock type used for the protected phase.
    /// * `R` - Successful task result type.
    /// * `E` - Task error type implementing `Error + Send + Sync + 'static`.
    /// * `F` - One-shot token-aware task callback type.
    ///
    /// # Returns
    ///
    /// The single terminal lifecycle outcome.
    ///
    /// # Panics
    ///
    /// Panics from the first condition check, `prepare`, `commit`, and a
    /// normal (non-panic-triggered) `rollback` propagate directly. A panic
    /// during the locked phase (lock acquisition, the second condition check,
    /// task execution, lock release, or unstarted task cleanup after the
    /// second check rejects) triggers rollback with
    /// [`RollbackCause::Panicked`] only while unwinding is enabled
    /// (`panic = "unwind"`); after cleanup, the original panic resumes.
    /// Errors or panics from that panic-triggered rollback, and a panic while
    /// dropping its token, are silently discarded so they cannot replace the
    /// original panic. With `panic = "abort"`, unwind-based rollback does not
    /// run. Use [`Self::run_catching`] or [`Self::run_with_token_catching`]
    /// when both the original panic and rollback outcome must be observed.
    #[inline]
    pub fn run_with_token<L, R, E, F>(&self, lock: &L, task: F) -> LifecycleOutcome<R, E, C>
    where
        L: Lock + ?Sized,
        E: Error + Send + Sync + 'static,
        F: FnOnce(&mut P) -> Result<R, E>,
    {
        if !self.core.check_initial() {
            return LifecycleOutcome::InitialConditionNotMet;
        }
        let mut token = match (self.prepare)() {
            Ok(token) => token,
            Err(error) => {
                return LifecycleOutcome::PrepareFailed(error);
            }
        };

        match self.core.execute_locked_catching(lock, || task(&mut token)) {
            Ok(LockedExecution::ConditionNotMet) => self.finish_rollback(token, RollbackExecution::ConditionNotMet),
            Ok(LockedExecution::Task(Ok(value))) => self.finish_commit(token, value),
            Ok(LockedExecution::Task(Err(error))) => self.finish_rollback(token, RollbackExecution::TaskFailed(error)),
            Err(panic) => self.rollback_then_resume(token, panic),
        }
    }

    /// Runs a task with panic capture enabled.
    ///
    /// This method uses the same early-return cleanup and failure priority as
    /// [`Self::run_with_token_catching`]. An unexecuted task cleanup panic
    /// after an initial false check is represented by
    /// [`CapturedLifecycleOutcome::TaskCleanupPanicked`]. If the second
    /// condition rejects and dropping the unexecuted task panics,
    /// `ExecutionPanicked` retains `TaskCleanup` metadata and the prepared
    /// token follows rollback. `TaskCleanupPanicked` remains limited to an
    /// initial rejection before a token exists. Any failure or panic before
    /// the task starts (the first condition check, `prepare`, lock
    /// acquisition, the second condition check, or lock release) takes
    /// precedence over a panic while dropping the unstarted task. A
    /// lock-release panic also takes precedence over a panic while dropping
    /// the task outcome.
    ///
    /// Capture requires unwinding; `panic=abort` and panic hooks that abort
    /// cannot produce a result. It does not undo side effects, cover panics
    /// from dropping returned values after this method returns, or guarantee
    /// recovery from a second panic during an active unwind.
    ///
    /// See the locking and synchronization contract on
    /// [LifecycleDclExecutor](crate::LifecycleDclExecutor), including
    /// shared-mode limitations and coordination of callbacks outside the
    /// guard.
    ///
    /// # Parameters
    ///
    /// * `lock` - Lock used for this invocation.
    /// * `task` - Task to run in the locked phase.
    ///
    /// # Type Parameters
    ///
    /// * `L` - Lock type used for the protected phase.
    /// * `R` - Successful task result type.
    /// * `E` - Task error type implementing `Error + Send + Sync + 'static`.
    /// * `F` - One-shot task callback type.
    ///
    /// # Returns
    ///
    /// Captured lifecycle outcome when execution crosses panic boundaries.
    #[inline]
    pub fn run_catching<L, R, E, F>(&self, lock: &L, task: F) -> CapturedLifecycleOutcome<R, E, C>
    where
        L: Lock + ?Sized,
        E: Error + Send + Sync + 'static,
        F: FnOnce() -> Result<R, E>,
    {
        self.run_with_token_catching(lock, move |_| task())
    }

    /// Runs a task with panic capture enabled.
    ///
    /// See the locking and synchronization contract on
    /// [LifecycleDclExecutor](crate::LifecycleDclExecutor), including
    /// shared-mode limitations and coordination of callbacks outside the
    /// guard.
    ///
    /// # Parameters
    ///
    /// * `lock` - Lock used for this invocation.
    /// * `task` - Token-aware task to run in the locked phase.
    ///
    /// # Type Parameters
    ///
    /// * `L` - Lock type used for the protected phase.
    /// * `R` - Successful task result type.
    /// * `E` - Task error type implementing `Error + Send + Sync + 'static`.
    /// * `F` - One-shot token-aware task callback type.
    ///
    /// # Returns
    ///
    /// Captured lifecycle outcome preserving task/rollback panics. If the
    /// first condition is false, an unexecuted task cleanup panic is returned
    /// as [`CapturedLifecycleOutcome::TaskCleanupPanicked`]. If the second
    /// condition rejects and dropping the unexecuted task panics,
    /// `ExecutionPanicked` retains `TaskCleanup` metadata and the prepared
    /// token follows rollback. `TaskCleanupPanicked` remains limited to an
    /// initial rejection before a token exists. Any failure or panic before
    /// the task starts (the first condition check, `prepare`, lock
    /// acquisition, the second condition check, or lock release) takes
    /// precedence over a panic while dropping the unstarted task. A
    /// lock-release panic also takes precedence over a panic while dropping
    /// the task outcome. Prepare error and prepare panic occur without a token,
    /// so neither commit nor rollback runs.
    ///
    /// Capture requires unwinding; `panic=abort` and panic hooks that abort
    /// cannot produce a result. Capturing a panic does not undo side effects,
    /// cover panics from dropping returned values after this method returns,
    /// or guarantee recovery from a second panic during an active unwind.
    pub fn run_with_token_catching<L, R, E, F>(&self, lock: &L, task: F) -> CapturedLifecycleOutcome<R, E, C>
    where
        L: Lock + ?Sized,
        E: Error + Send + Sync + 'static,
        F: FnOnce(&mut P) -> Result<R, E>,
    {
        match self.core.check_initial_catching() {
            Ok(true) => {}
            Ok(false) => {
                return match drop_task_catching(task) {
                    Ok(()) => CapturedLifecycleOutcome::InitialConditionNotMet,
                    Err(panic) => CapturedLifecycleOutcome::TaskCleanupPanicked(panic),
                };
            }
            Err(panic) => {
                drop(drop_task_catching(task));
                return CapturedLifecycleOutcome::InitialConditionCheckPanicked(panic);
            }
        }

        let mut token = match catch_phase(PanicPhase::Prepare, || (self.prepare)()) {
            Ok(Ok(token)) => token,
            Ok(Err(error)) => {
                drop(drop_task_catching(task));
                return CapturedLifecycleOutcome::PrepareFailed(error);
            }
            Err(panic) => {
                drop(drop_task_catching(task));
                return CapturedLifecycleOutcome::PreparePanicked(panic);
            }
        };

        match self.core.execute_locked_catching(lock, || task(&mut token)) {
            Ok(LockedExecution::ConditionNotMet) => {
                self.finish_rollback_catching(token, CapturedRollbackExecution::ConditionNotMet)
            }
            Ok(LockedExecution::Task(Ok(value))) => self.finish_commit_catching(token, value),
            Ok(LockedExecution::Task(Err(error))) => {
                self.finish_rollback_catching(token, CapturedRollbackExecution::TaskFailed(error))
            }
            Err(panic) => self.finish_rollback_catching(token, CapturedRollbackExecution::Panicked(panic)),
        }
    }

    /// Finalizes a successful task without holding the executor lock.
    ///
    /// # Parameters
    ///
    /// * `token` - Prepared token consumed by the commit callback or dropped
    ///   when no callback is configured.
    /// * `value` - Successful task result preserved in the lifecycle outcome.
    ///
    /// # Type Parameters
    ///
    /// * `R` - Successful task result type.
    /// * `E` - Task error type preserved in the outcome type.
    ///
    /// # Panics
    ///
    /// Propagates a panic from the commit callback or token destructor.
    #[inline]
    fn finish_commit<R, E>(&self, token: P, value: R) -> LifecycleOutcome<R, E, C> {
        let commit = finalize_commit(self.commit.as_deref(), token);
        LifecycleOutcome::TaskSucceeded { value, commit }
    }

    /// Finalizes a successful task without holding the executor lock.
    ///
    /// # Parameters
    ///
    /// * `token` - Prepared token consumed by the captured commit callback.
    /// * `value` - Successful task result preserved in the captured outcome.
    ///
    /// # Type Parameters
    ///
    /// * `R` - Successful task result type.
    /// * `E` - Task error type preserved in the outcome type.
    fn finish_commit_catching<R, E>(&self, token: P, value: R) -> CapturedLifecycleOutcome<R, E, C> {
        let commit = finalize_commit_catching(self.commit.as_deref(), token);
        CapturedLifecycleOutcome::TaskSucceeded { value, commit }
    }

    /// Finalizes an unsuccessful invocation without holding the executor lock.
    ///
    /// # Parameters
    ///
    /// * `token` - Prepared token consumed by the rollback callback or dropped
    ///   when no callback is configured.
    /// * `execution` - Failed or rejected execution whose cause and task error
    ///   are preserved in the outcome.
    ///
    /// # Type Parameters
    ///
    /// * `R` - Successful task result type.
    /// * `E` - Task error type implementing `Error + Send + Sync + 'static`.
    ///
    /// # Panics
    ///
    /// Propagates a panic from the rollback callback or token destructor.
    #[inline]
    fn finish_rollback<R, E>(&self, token: P, execution: RollbackExecution<E>) -> LifecycleOutcome<R, E, C>
    where
        E: Error + Send + Sync + 'static,
    {
        let cause = execution.cause();
        let rollback = finalize_rollback(self.rollback.as_deref(), token, cause);
        execution.into_outcome(rollback)
    }

    /// Finalizes an unsuccessful invocation without holding the executor lock.
    ///
    /// # Parameters
    ///
    /// * `token` - Prepared token consumed by the captured rollback callback.
    /// * `execution` - Captured failure whose cause and task error are
    ///   preserved in the outcome.
    ///
    /// # Type Parameters
    ///
    /// * `R` - Successful task result type.
    /// * `E` - Task error type implementing `Error + Send + Sync + 'static`.
    fn finish_rollback_catching<R, E>(
        &self,
        token: P,
        execution: CapturedRollbackExecution<E>,
    ) -> CapturedLifecycleOutcome<R, E, C>
    where
        E: Error + Send + Sync + 'static,
    {
        let cause = execution.cause();
        let rollback = finalize_rollback_catching(self.rollback.as_deref(), token, cause);
        execution.into_outcome(rollback)
    }

    /// Attempts rollback after a locked-phase panic and then resumes the
    /// original unwind payload.
    ///
    /// # Parameters
    ///
    /// * `token` - Prepared token offered to rollback or dropped during
    ///   best-effort cleanup.
    /// * `panic` - Original locked-phase panic to resume after cleanup.
    ///
    /// # Panics
    ///
    /// Always resumes unwinding with the original locked-phase panic after
    /// best-effort rollback cleanup.
    #[inline]
    fn rollback_then_resume(&self, token: P, panic: PanicInfo) -> ! {
        if let Some(rollback) = &self.rollback {
            Self::discard_secondary(|| {
                let _ = rollback(token, RollbackCause::Panicked(&panic));
            });
        } else {
            Self::discard_secondary(|| drop(token));
        }
        panic.resume_unwind()
    }

    /// Runs and discards secondary cleanup work without allowing its result,
    /// panic payload, or destructor panic to replace an earlier panic.
    ///
    /// # Parameters
    ///
    /// * `operation` - One-shot cleanup operation whose result and panic are
    ///   discarded if it fails.
    ///
    /// # Type Parameters
    ///
    /// * `F` - Secondary cleanup callback type.
    #[inline]
    fn discard_secondary<F>(operation: F)
    where
        F: FnOnce(),
    {
        let secondary = catch_unwind(AssertUnwindSafe(|| {
            let _ = catch_unwind(AssertUnwindSafe(operation));
        }));
        if let Err(payload) = secondary {
            std::mem::forget(payload);
        }
    }
}

impl<P, C> Clone for LifecycleDclExecutor<P, C> {
    /// Shares all erased callbacks.
    #[inline]
    fn clone(&self) -> Self {
        Self {
            core: self.core.clone(),
            prepare: Arc::clone(&self.prepare),
            commit: self.commit.as_ref().map(Arc::clone),
            rollback: self.rollback.as_ref().map(Arc::clone),
        }
    }
}

/// Implements [`fmt::Debug`] for [`LifecycleDclExecutor`].
impl<P, C> fmt::Debug for LifecycleDclExecutor<P, C> {
    /// Formats the executor's configured finalizer presence without exposing
    /// callbacks.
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
        formatter
            .debug_struct("LifecycleDclExecutor")
            .field("has_commit", &self.commit.is_some())
            .field("has_rollback", &self.rollback.is_some())
            .finish_non_exhaustive()
    }
}
