// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================
//! No-commit lifecycle builder stage requiring rollback.

use std::fmt;
use std::sync::Arc;

use crate::RollbackCause;
use crate::double_checked::LifecycleReadyBuilder;
use crate::double_checked::PrepareCallback;
use crate::double_checked::RollbackCallback;
use crate::double_checked::internal::DclCore;

/// Builder stage representing `no_commit` and requiring rollback.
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
/// let rollback_builder = LifecycleDclExecutor::builder()
///     .when(|| true)
///     .prepare(|| Ok::<u32, ()>(1))
///     .no_commit();
/// let outcome = rollback_builder
///     .rollback(|_, _| Ok(()))
///     .build()
///     .run(&Mutex::new(()), || Err::<u32, _>(std::io::Error::other("task failed")));
/// assert!(matches!(outcome, LifecycleOutcome::TaskFailed { .. }));
/// ```
#[must_use = "the no-commit stage requires rollback"]
pub struct LifecycleRollbackBuilder<P, C> {
    /// DCL predicate configuration.
    core: DclCore,
    /// Per-invocation token producer.
    prepare: PrepareCallback<P, C>,
}

impl<P, C> LifecycleRollbackBuilder<P, C> {
    /// Creates the no-commit builder stage.
    ///
    /// # Parameters
    ///
    /// * `core` - DCL predicate configuration.
    /// * `prepare` - Erased prepare callback.
    ///
    /// # Type Parameters
    ///
    /// * `P` - Per-invocation token type.
    /// * `C` - Lifecycle callback error type.
    ///
    /// # Returns
    ///
    /// A builder requiring rollback.
    #[inline]
    pub(crate) fn new(core: DclCore, prepare: PrepareCallback<P, C>) -> Self {
        Self { core, prepare }
    }

    /// Sets the required unsuccessful-path token consumer.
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
    /// A complete builder with no commit and a configured rollback.
    ///
    /// # Errors
    ///
    /// This method only stores `rollback`; an error returned when rollback
    /// later runs is preserved in
    /// [`crate::CapturedFinalizationOutcome::Failed`] by
    /// [`crate::LifecycleDclExecutor::run_with_token_catching`] (and in
    /// [`crate::FinalizationOutcome::Failed`] by the non-catching methods).
    /// On the non-catching panic-triggered cleanup path of
    /// [`crate::LifecycleDclExecutor::run_with_token`], rollback errors are
    /// discarded while the original locked-phase panic resumes.
    ///
    /// # Panics
    ///
    /// This method does not invoke `rollback`. A rollback panic during normal
    /// finalization propagates from `run_with_token`; a rollback panic during
    /// panic-triggered cleanup in `run_with_token` is discarded so the
    /// original locked-phase panic resumes. Use
    /// [`crate::LifecycleDclExecutor::run_with_token_catching`] to capture
    /// rollback panics in [`crate::CapturedFinalizationOutcome::Failed`].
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
        LifecycleReadyBuilder::new(self.core, self.prepare, None, Some(rollback))
    }
}

/// Implements [`fmt::Debug`] for [`LifecycleRollbackBuilder`].
impl<P, C> fmt::Debug for LifecycleRollbackBuilder<P, C> {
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
        formatter
            .debug_struct("LifecycleRollbackBuilder")
            .finish_non_exhaustive()
    }
}
