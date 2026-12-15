// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================
//! Commit-configured lifecycle builder stage.

use std::fmt;
use std::sync::Arc;

use crate::double_checked::CommitCallback;
use crate::double_checked::LifecycleReadyBuilder;
use crate::double_checked::PrepareCallback;
use crate::double_checked::RollbackCallback;
use crate::double_checked::RollbackCause;
use crate::double_checked::internal::DclCore;

/// Builder stage requiring a rollback/no-rollback choice.
///
/// # Type Parameters
///
/// * `P` - Per-invocation token type produced by `prepare`.
/// * `C` - Error type returned by lifecycle callbacks.
///
/// # Examples
///
/// ```
/// use std::sync::Mutex;
///
/// use qubit_dcl::{LifecycleDclExecutor, LifecycleOutcome};
///
/// let commit_builder = LifecycleDclExecutor::builder()
///     .when(|| true)
///     .prepare(|| Ok::<u32, ()>(1))
///     .commit(|_| Ok(()));
/// let outcome = commit_builder
///     .rollback(|_, _| Ok(()))
///     .build()
///     .run(&Mutex::new(()), || Err::<u32, _>(std::io::Error::other("task failed")));
/// assert!(matches!(outcome, LifecycleOutcome::TaskFailed { .. }));
/// ```
#[must_use = "the commit stage requires rollback or no_rollback"]
pub struct LifecycleCommitBuilder<P, C> {
    /// DCL predicate configuration.
    core: DclCore,
    /// Per-invocation token producer.
    prepare: PrepareCallback<P, C>,
    /// Successful-path token consumer.
    commit: CommitCallback<P, C>,
}

impl<P, C> LifecycleCommitBuilder<P, C> {
    /// Creates the commit-configured builder stage.
    ///
    /// # Parameters
    ///
    /// * `core` - DCL predicate configuration.
    /// * `prepare` - Erased prepare callback.
    /// * `commit` - Erased commit callback.
    ///
    /// # Type Parameters
    ///
    /// * `P` - Per-invocation token type.
    /// * `C` - Lifecycle callback error type.
    ///
    /// # Returns
    ///
    /// A builder requiring a rollback choice.
    #[inline]
    pub(crate) fn new(core: DclCore, prepare: PrepareCallback<P, C>, commit: CommitCallback<P, C>) -> Self {
        Self { core, prepare, commit }
    }

    /// Sets the unsuccessful-path token consumer.
    ///
    /// # Parameters
    ///
    /// * `rollback` - Callback receiving the token and structured failure cause
    ///   after lock release.
    ///
    /// # Type Parameters
    ///
    /// * `F` - Rollback callback type.
    ///
    /// # Returns
    ///
    /// A complete builder ready to build.
    ///
    /// # Errors
    ///
    /// This method only stores `rollback`. If rollback later returns an error,
    /// it is preserved in [`crate::CapturedFinalizationOutcome::Failed`] by
    /// [`crate::LifecycleDclExecutor::run_catching`] and
    /// [`crate::LifecycleDclExecutor::run_with_token_catching`], and in
    /// [`crate::FinalizationOutcome::Failed`] on the normal paths of
    /// [`crate::LifecycleDclExecutor::run`] and
    /// [`crate::LifecycleDclExecutor::run_with_token`]. During lock-held
    /// panic-triggered cleanup in either non-catching method, rollback errors
    /// are discarded so the original locked-phase panic can resume.
    ///
    /// # Panics
    ///
    /// This method does not invoke `rollback`. A rollback panic during normal
    /// finalization propagates directly from
    /// [`crate::LifecycleDclExecutor::run`]
    /// or [`crate::LifecycleDclExecutor::run_with_token`]. During lock-held
    /// panic-triggered cleanup in either method, a rollback panic is discarded
    /// so the original locked-phase panic can resume. Use
    /// [`crate::LifecycleDclExecutor::run_catching`] or
    /// [`crate::LifecycleDclExecutor::run_with_token_catching`] to capture
    /// rollback panics in [`crate::CapturedFinalizationOutcome::Panicked`].
    ///
    /// # Synchronization
    ///
    /// `rollback` is stored as a shared `Fn` callback and may be called
    /// concurrently for separate invocations. Its borrowed cause is valid only
    /// for that callback invocation.
    ///
    /// # Locking
    ///
    /// `rollback` runs after the executor lock is released and does not
    /// automatically reacquire it.
    #[inline]
    pub fn rollback<F>(self, rollback: F) -> LifecycleReadyBuilder<P, C>
    where
        F: for<'a> Fn(P, RollbackCause<'a>) -> Result<(), C> + Send + Sync + 'static,
    {
        let rollback: RollbackCallback<P, C> = Arc::new(rollback);
        LifecycleReadyBuilder::new(self.core, self.prepare, Some(self.commit), Some(rollback))
    }

    /// Declares that unsuccessful invocations do not require rollback.
    ///
    /// # Returns
    ///
    /// A complete builder ready to build.
    #[inline]
    pub fn no_rollback(self) -> LifecycleReadyBuilder<P, C> {
        LifecycleReadyBuilder::new(self.core, self.prepare, Some(self.commit), None)
    }
}

/// Implements [`fmt::Debug`] for [`LifecycleCommitBuilder`].
impl<P, C> fmt::Debug for LifecycleCommitBuilder<P, C> {
    /// Formats the builder without exposing its callbacks.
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
        formatter.debug_struct("LifecycleCommitBuilder").finish_non_exhaustive()
    }
}
