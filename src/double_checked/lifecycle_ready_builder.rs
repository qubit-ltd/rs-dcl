// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================
//! Complete lifecycle builder stage.

use std::fmt;

use crate::double_checked::CommitCallback;
use crate::double_checked::LifecycleDclExecutor;
use crate::double_checked::PrepareCallback;
use crate::double_checked::RollbackCallback;
use crate::double_checked::internal::DclCore;

/// Typestate-validated lifecycle builder ready to build.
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
/// let ready_builder = LifecycleDclExecutor::builder()
///     .when(|| true)
///     .prepare(|| Ok::<u32, ()>(1))
///     .no_commit()
///     .rollback(|_, _| Ok(()));
/// let outcome = ready_builder
///     .build()
///     .run(&Mutex::new(()), || Err::<u32, _>(std::io::Error::other("task failed")));
/// assert!(matches!(outcome, LifecycleOutcome::TaskFailed { .. }));
/// ```
#[must_use = "the ready builder must be consumed by build"]
pub struct LifecycleReadyBuilder<P, C> {
    /// DCL predicate configuration.
    core: DclCore,
    /// Per-invocation token producer.
    prepare: PrepareCallback<P, C>,
    /// Optional successful-path token consumer.
    commit: Option<CommitCallback<P, C>>,
    /// Optional unsuccessful-path token consumer.
    rollback: Option<RollbackCallback<P, C>>,
}

impl<P, C> LifecycleReadyBuilder<P, C> {
    /// Creates a complete typestate-validated builder.
    ///
    /// # Parameters
    ///
    /// * `core` - DCL predicate configuration.
    /// * `prepare` - Erased prepare callback.
    /// * `commit` - Selected commit callback, if required.
    /// * `rollback` - Selected rollback callback, if required.
    ///
    /// # Type Parameters
    ///
    /// * `P` - Per-invocation token type.
    /// * `C` - Lifecycle callback error type.
    ///
    /// # Returns
    ///
    /// A builder exposing only [`Self::build`].
    #[inline]
    pub(crate) fn new(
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

    /// Builds a reusable lifecycle DCL executor.
    ///
    /// # Returns
    ///
    /// An executor sharing callbacks while producing an independent token for
    /// each invocation.
    #[inline]
    pub fn build(self) -> LifecycleDclExecutor<P, C> {
        LifecycleDclExecutor::from_parts(self.core, self.prepare, self.commit, self.rollback)
    }
}

/// Implements [`fmt::Debug`] for [`LifecycleReadyBuilder`].
impl<P, C> fmt::Debug for LifecycleReadyBuilder<P, C> {
    /// Formats the builder's configured finalizer presence without exposing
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
            .debug_struct("LifecycleReadyBuilder")
            .field("has_commit", &self.commit.is_some())
            .field("has_rollback", &self.rollback.is_some())
            .finish_non_exhaustive()
    }
}
