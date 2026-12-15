// =============================================================================
//    Copyright (c) 2025 - 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================
//! Tests for lifecycle execution outcomes.

use std::io;

use qubit_dcl::FinalizationOutcome;
use qubit_dcl::LifecycleOutcome;

/// Verifies every non-panic lifecycle branch remains distinguishable.
#[test]
fn test_lifecycle_outcome_non_panic_states_are_distinct() {
    let initial: LifecycleOutcome<(), io::Error, io::Error> = LifecycleOutcome::InitialConditionNotMet;
    let prepare: LifecycleOutcome<(), io::Error, io::Error> =
        LifecycleOutcome::PrepareFailed(io::Error::other("prepare"));
    let success: LifecycleOutcome<u32, io::Error, io::Error> = LifecycleOutcome::TaskSucceeded {
        value: 42,
        commit: FinalizationOutcome::Succeeded,
    };
    let second: LifecycleOutcome<(), io::Error, io::Error> = LifecycleOutcome::SecondConditionNotMet {
        rollback: FinalizationOutcome::Succeeded,
    };
    let task: LifecycleOutcome<(), io::Error, io::Error> = LifecycleOutcome::TaskFailed {
        error: io::Error::other("task"),
        rollback: FinalizationOutcome::Failed(io::Error::other("rollback")),
    };

    assert!(matches!(initial, LifecycleOutcome::InitialConditionNotMet));
    match prepare {
        LifecycleOutcome::PrepareFailed(error) => assert_eq!(error.to_string(), "prepare"),
        other => panic!("expected prepare failure, got {other:?}"),
    }
    assert!(matches!(
        success,
        LifecycleOutcome::TaskSucceeded {
            value: 42,
            commit: FinalizationOutcome::Succeeded,
        }
    ));
    assert!(matches!(
        second,
        LifecycleOutcome::SecondConditionNotMet {
            rollback: FinalizationOutcome::Succeeded,
        }
    ));
    match task {
        LifecycleOutcome::TaskFailed { error, rollback } => {
            assert_eq!(error.to_string(), "task");
            assert!(matches!(rollback, FinalizationOutcome::Failed(error) if error.to_string() == "rollback"));
        }
        other => panic!("expected task failure, got {other:?}"),
    }
}

#[test]
fn test_lifecycle_outcome_value_traits() {
    let values: [LifecycleOutcome<u8, u16, u32>; 5] = [
        LifecycleOutcome::InitialConditionNotMet,
        LifecycleOutcome::PrepareFailed(4),
        LifecycleOutcome::TaskSucceeded {
            value: 1,
            commit: FinalizationOutcome::Succeeded,
        },
        LifecycleOutcome::SecondConditionNotMet {
            rollback: FinalizationOutcome::Failed(3),
        },
        LifecycleOutcome::TaskFailed {
            error: 2,
            rollback: FinalizationOutcome::NotRequired,
        },
    ];
    assert!(format!("{:?}", values[0]).contains("InitialConditionNotMet"));
    assert_eq!(values[0].clone(), LifecycleOutcome::InitialConditionNotMet);
    assert_eq!(values[1], LifecycleOutcome::PrepareFailed(4));
    assert_eq!(
        values[2],
        LifecycleOutcome::TaskSucceeded {
            value: 1,
            commit: FinalizationOutcome::Succeeded
        }
    );
    assert_eq!(
        values[3],
        LifecycleOutcome::SecondConditionNotMet {
            rollback: FinalizationOutcome::Failed(3)
        }
    );
    assert_eq!(
        values[4],
        LifecycleOutcome::TaskFailed {
            error: 2,
            rollback: FinalizationOutcome::NotRequired
        }
    );
    fn assert_eq_trait<T: Eq>() {}
    assert_eq_trait::<LifecycleOutcome<u8, u16, u32>>();
}
