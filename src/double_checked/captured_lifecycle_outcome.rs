// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================
//! Captured lifecycle outcomes for panic-aware invocations.

use crate::double_checked::CapturedFinalizationOutcome;
use crate::double_checked::PanicInfo;

/// Describes lifecycle invocation outcomes when panic capture is enabled.
///
/// Exhaustive matches must handle [`Self::TaskCleanupPanicked`] as a cleanup
/// failure after initial rejection, before a token exists and without rollback.
/// A task cleanup panic after second-condition rejection is represented by
/// [`Self::ExecutionPanicked`] and follows rollback with its prepared token.
///
/// # Type Parameters
///
/// * `R` - Value type returned by the guarded task.
/// * `E` - Error type returned by the guarded task.
/// * `C` - Error type returned by lifecycle callbacks.
///
/// # Examples
///
/// ```
/// use qubit_dcl::CapturedLifecycleOutcome;
///
/// let outcome: CapturedLifecycleOutcome<(), (), ()> =
///     CapturedLifecycleOutcome::InitialConditionNotMet;
/// assert!(matches!(
///     outcome,
///     CapturedLifecycleOutcome::InitialConditionNotMet
/// ));
/// ```
#[derive(Debug)]
#[must_use = "the captured lifecycle outcome must be inspected"]
pub enum CapturedLifecycleOutcome<R, E, C> {
    /// The lock-free condition check returned `false` before prepare started.
    InitialConditionNotMet,
    /// The lock-free condition check panicked before prepare started.
    InitialConditionCheckPanicked(
        /// Captured panic details identifying the initial condition phase.
        PanicInfo,
    ),
    /// Dropping the unexecuted task panicked after the initial condition was
    /// false. No token was created and no lock or finalization callback ran.
    TaskCleanupPanicked(
        /// Captured panic details from dropping the task before prepare.
        PanicInfo,
    ),
    /// Prepare returned its original lifecycle error without producing a token.
    PrepareFailed(
        /// The lifecycle callback's original prepare error.
        C,
    ),
    /// Prepare panicked without producing a usable token.
    PreparePanicked(
        /// Captured panic details identifying the prepare phase.
        PanicInfo,
    ),
    /// The task returned a value and the token followed the commit path.
    TaskSucceeded {
        /// Original value returned by the task.
        value: R,
        /// Outcome of commit or of dropping a token that required no commit.
        commit: CapturedFinalizationOutcome<C>,
    },
    /// The second condition check returned `false` after prepare completed.
    SecondConditionNotMet {
        /// Outcome of rollback or of dropping a token that required no
        /// rollback.
        rollback: CapturedFinalizationOutcome<C>,
    },
    /// The task returned its original error and the token followed rollback.
    TaskFailed {
        /// Original error returned by the task.
        error: E,
        /// Outcome of rollback or of dropping a token that required no
        /// rollback.
        rollback: CapturedFinalizationOutcome<C>,
    },
    /// Locked execution panicked after prepare and the token followed rollback.
    /// A task cleanup panic after second-condition rejection retains
    /// [`crate::double_checked::PanicPhase::TaskCleanup`] here.
    ExecutionPanicked {
        /// Original panic captured from lock acquisition, the second condition
        /// check, the task, lock release, or unstarted task cleanup after the
        /// second condition check rejects.
        panic: PanicInfo,
        /// Outcome of rollback or of dropping a token that required no
        /// rollback.
        rollback: CapturedFinalizationOutcome<C>,
    },
}
