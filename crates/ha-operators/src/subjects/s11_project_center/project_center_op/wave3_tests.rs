    use super::*;

    #[test]
    fn failed_task_overview_visibility_table_is_complete_and_disjoint_over_all_16_states() {
        for a in [false, true] {
            for b in [false, true] {
                for c in [false, true] {
                    for d in [false, true] {
                        let res = evaluate_failed_task_overview_visibility(
                            FailedTaskOverviewVisibilityFacts {
                                is_failed_or_stopped_unclosed: a,
                                has_dead_ancestor: b,
                                superseded_by_newer_sibling: c,
                                parent_is_actively_handling: d,
                            },
                        );
                        assert!(res.is_ok(), "failed for ({a},{b},{c},{d}): {res:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn requirements_goal_probing_tables_respect_priority_order() {
        assert_eq!(requirements_doc_candidate_count(), 3);
        assert_eq!(
            requirements_doc_candidate(1).map(|r| r.rel_path),
            Some(".appsdk/requirements.json")
        );
        assert_eq!(
            requirements_doc_candidate(2).map(|r| r.rel_path),
            Some("docs/requirements.md")
        );
        assert_eq!(
            requirements_doc_candidate(3).map(|r| r.rel_path),
            Some("REQUIREMENTS.md")
        );

        let j1 = r#"{"title":"Top Title","goal":"Fallback Goal","project_id":"p1"}"#;
        assert_eq!(
            extract_requirements_goal_from_json(j1).as_deref(),
            Some("Top Title")
        );

        let j2 = r#"{"requirements":[{"summary":"Req Summary"}],"project_id":"p1"}"#;
        assert_eq!(
            extract_requirements_goal_from_json(j2).as_deref(),
            Some("Req Summary")
        );

        let j3 = r#"{"changes":[{"result":{"status":"active","text":"First line\nSecond line"}}],"project_id":"p1"}"#;
        assert_eq!(
            extract_requirements_goal_from_json(j3).as_deref(),
            Some("First line")
        );

        let j4 = r#"{"projectId":"proj-camel"}"#;
        assert_eq!(
            extract_requirements_goal_from_json(j4).as_deref(),
            Some("proj-camel")
        );

        assert_eq!(
            extract_requirements_goal_from_markdown("\n# Main Goal\nDetails").as_deref(),
            Some("Main Goal")
        );
    }
