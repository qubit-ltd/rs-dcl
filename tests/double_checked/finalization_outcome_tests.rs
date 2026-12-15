// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================
//! Tests for lifecycle finalization outcomes.

use std::io;

use qubit_dcl::FinalizationOutcome;

/// Verifies every non-panic finalization state remains distinguishable.
#[test]
fn test_finalization_outcome_non_panic_states_are_distinct() {
    let outcomes: [FinalizationOutcome<io::Error>; 3] = [
        FinalizationOutcome::NotRequired,
        FinalizationOutcome::Succeeded,
        FinalizationOutcome::Failed(io::Error::other("finalization")),
    ];

    assert!(
        matches!(outcomes[0], FinalizationOutcome::NotRequired),
        "not-required finalization should remain distinguishable"
    );
    assert!(
        matches!(outcomes[1], FinalizationOutcome::Succeeded),
        "successful finalization should remain distinguishable"
    );
    assert!(
        matches!(outcomes[2], FinalizationOutcome::Failed(_)),
        "failed finalization should remain distinguishable"
    );
}

#[test]
fn test_finalization_outcome_value_traits() {
    let value = FinalizationOutcome::Failed(7_u8);
    assert_eq!(value.clone(), FinalizationOutcome::Failed(7));
    assert_eq!(FinalizationOutcome::<u8>::NotRequired, FinalizationOutcome::NotRequired);
    assert_eq!(FinalizationOutcome::<u8>::Succeeded, FinalizationOutcome::Succeeded);
    fn assert_eq_trait<T: Eq>() {}
    assert_eq_trait::<FinalizationOutcome<u8>>();
    assert!(format!("{value:?}").contains("Failed"));
}
