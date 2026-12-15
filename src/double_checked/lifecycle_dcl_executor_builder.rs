// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================
//! Initial builder stage for the lifecycle DCL executor.

use crate::double_checked::LifecyclePredicateBuilder;
use crate::double_checked::internal::DclCore;

/// Builder stage that cannot proceed without a predicate.
///
/// # Examples
///
/// ```
/// use std::sync::Mutex;
///
/// use qubit_dcl::{LifecycleDclExecutor, LifecycleOutcome};
///
/// let initial_builder = LifecycleDclExecutor::builder();
/// let outcome = initial_builder
///     .when(|| true)
///     .prepare(|| Ok::<u32, ()>(1))
///     .commit(|_| Ok(()))
///     .no_rollback()
///     .build()
///     .run(&Mutex::new(()), || Ok::<u32, std::io::Error>(7));
/// assert!(matches!(outcome, LifecycleOutcome::TaskSucceeded { value: 7, .. }));
/// ```
#[must_use = "the builder must be completed with when and lifecycle stages"]
#[derive(Debug)]
pub struct LifecycleDclExecutorBuilder;

impl LifecycleDclExecutorBuilder {
    /// Creates the initial lifecycle builder stage.
    ///
    /// # Returns
    ///
    /// A builder requiring [`Self::when`].
    #[inline]
    pub(crate) fn new() -> Self {
        Self
    }

    /// Sets the lock-free condition evaluated before and after locking.
    ///
    /// # Parameters
    ///
    /// * `predicate` - Thread-safe, zero-argument condition callback.
    ///
    /// # Type Parameters
    ///
    /// * `F` - Thread-safe predicate callback type.
    ///
    /// # Returns
    ///
    /// A builder that accepts lifecycle preparation.
    ///
    /// # Errors
    ///
    /// This method only stores `predicate`; lifecycle and task errors are
    /// reported by the built executor.
    ///
    /// # Panics
    ///
    /// This method does not invoke `predicate`. Predicate panics can only occur
    /// during executor execution.
    ///
    /// # Synchronization
    ///
    /// `predicate` must perform an atomic or equivalently synchronized read and
    /// must be safe for concurrent calls.
    ///
    /// # Locking
    ///
    /// `predicate` runs once without the executor lock and again while holding
    /// it. It must not acquire the same underlying lock itself.
    #[inline]
    pub fn when<F>(self, predicate: F) -> LifecyclePredicateBuilder
    where
        F: Fn() -> bool + Send + Sync + 'static,
    {
        LifecyclePredicateBuilder::new(DclCore::new(predicate))
    }
}
