    use super::*;

    #[test]
    fn failed_task_overview_visibility_retires_superseded_and_classifies_live_handling() {
        assert_eq!(
            evaluate_failed_task_overview_visibility(FailedTaskOverviewVisibilityFacts {
                is_failed_or_stopped_unclosed: false,
                has_dead_ancestor: false,
                superseded_by_newer_sibling: false,
                parent_is_actively_handling: true,
            })
            .unwrap(),
            FailedTaskOverviewVisibility::Hide
        );
        assert_eq!(
            evaluate_failed_task_overview_visibility(FailedTaskOverviewVisibilityFacts {
                is_failed_or_stopped_unclosed: true,
                has_dead_ancestor: true,
                superseded_by_newer_sibling: false,
                parent_is_actively_handling: true,
            })
            .unwrap(),
            FailedTaskOverviewVisibility::Hide
        );
        assert_eq!(
            evaluate_failed_task_overview_visibility(FailedTaskOverviewVisibilityFacts {
                is_failed_or_stopped_unclosed: true,
                has_dead_ancestor: false,
                superseded_by_newer_sibling: true,
                parent_is_actively_handling: true,
            })
            .unwrap(),
            FailedTaskOverviewVisibility::HideSuperseded
        );
        assert_eq!(
            evaluate_failed_task_overview_visibility(FailedTaskOverviewVisibilityFacts {
                is_failed_or_stopped_unclosed: true,
                has_dead_ancestor: false,
                superseded_by_newer_sibling: false,
                parent_is_actively_handling: true,
            })
            .unwrap(),
            FailedTaskOverviewVisibility::ShowWithLiveHandling
        );
        assert_eq!(
            evaluate_failed_task_overview_visibility(FailedTaskOverviewVisibilityFacts {
                is_failed_or_stopped_unclosed: true,
                has_dead_ancestor: false,
                superseded_by_newer_sibling: false,
                parent_is_actively_handling: false,
            })
            .unwrap(),
            FailedTaskOverviewVisibility::ShowNeedsInternalRecovery
        );
    }
