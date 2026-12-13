//! This consumer is compiled unchanged against both workspace bindings.
use routecodex_v3_fsm::{
    decide, eval_deny_guards, indexed, matching, matching_map, member, ordered, position, precedence, DecisionError,
    select, select_id, TableFsmDriver, TableFsmEnabledOp, TableFsmOpRule, TableFsmSpec,
};
use std::collections::{BTreeMap, BTreeSet};

#[test]
fn cardinality_and_rank_are_explicit() {
    const ROWS: &[(usize, &str)] = &[(1, "a"), (2, "b"), (1, "c")];
    const DUPLICATE: Option<&str> = select_id(ROWS, 1);
    assert_eq!(DUPLICATE, None);
    assert_eq!(select_id(ROWS, 2), Some("b"));
    assert_eq!(select(ROWS, |r| r.0 == 1), None);
    assert_eq!(select(ROWS, |r| r.0 == 3), None);
    assert_eq!(decide(ROWS, |r| r.0 == 1, |_| panic!("ambiguous plan")), Err::<(), _>(DecisionError::Ambiguous));
    assert_eq!(decide(ROWS, |r| r.0 == 3, |_| panic!("missing plan")), Err::<(), _>(DecisionError::NoMatch));
    assert_eq!(decide(ROWS, |r| r.0 == 2, |r| r.1), Ok("b"));
    assert_eq!(ordered(ROWS, |r| r.0 == 1), Some(&ROWS[0]));
    assert_eq!(position(ROWS, |r| r.1 == "c"), Some(2));
    assert_eq!(
        matching(ROWS, |r| r.0 == 1).rev().collect::<Vec<_>>(),
        [&ROWS[2], &ROWS[0]]
    );
    assert_eq!(
        matching_map(ROWS, |r| (r.0 == 1).then_some(r.1)).collect::<Vec<_>>(),
        ["a", "c"]
    );
    assert_eq!(
        precedence(ROWS, |r| Some(r.0 as i32)),
        Err(vec![&ROWS[0], &ROWS[2]])
    );
    assert_eq!(precedence([2, 2, 1], |n| Some(*n)), Ok(Some(1)));
    assert_eq!(precedence([2, 2], |_| None), Ok(None));
    assert_eq!(
        indexed(&BTreeMap::from([(String::from("a"), 1)]), "a"),
        Some(&1)
    );
    assert!(member(&BTreeSet::from([String::from("a")]), "a"));
}

static SPEC: TableFsmSpec<u8, u8, bool, u8> = TableFsmSpec {
    is_terminal: |state| state == 2,
    terminal_reason: "finished",
    rules: &[
        TableFsmOpRule {
            op: 1,
            guard: |_, c| eval_deny_guards(c, &[(|b| !b, "blocked")]),
            plan: |_, _| 1,
        },
        TableFsmOpRule {
            op: 2,
            guard: |_, _| Ok(()),
            plan: |_, _| 2,
        },
    ],
    apply: |_, plan| *plan,
};

#[test]
fn driver_and_preview_have_the_same_guard_and_terminal_semantics() {
    assert_eq!(SPEC.first_enabled_plan(0, &false), Some(2));
    assert_eq!(SPEC.first_enabled_plan(0, &true), Some(1));
    assert_eq!(
        SPEC.enabled_operations(0, &false),
        [
            TableFsmEnabledOp::deny(1, "blocked"),
            TableFsmEnabledOp::allow(2)
        ]
    );
    let mut d = TableFsmDriver::new(&SPEC, 0, false, Some(|_| Some("done")));
    assert!(!*d.ctx());
    assert_eq!(d.advance(1), Err("blocked".into()));
    assert_eq!(d.state(), 0);
    assert!(d.trace().is_empty());
    assert_eq!(d.advance(2), Ok(2));
    assert_eq!(d.trace(), &["done"]);
    assert_eq!(d.advance(1), Err("finished".into()));
    assert_eq!(SPEC.first_enabled_plan(2, &true), None);
    assert!(SPEC
        .enabled_operations(2, &true)
        .iter()
        .all(|op| !op.enabled));
    let mut other = TableFsmDriver::new(&SPEC, 0, true, None);
    other.mark_terminal(2);
    assert_eq!(other.clone().state(), 2);
    assert!(other.trace().is_empty());
    assert_eq!(
        serde_json::to_string(&TableFsmEnabledOp::allow(1)).unwrap(),
        r#"{"op":1,"enabled":true}"#
    );
    let duplicate = TableFsmSpec {
        rules: &[
            TableFsmOpRule {
                op: 1,
                guard: |_, _| Ok(()),
                plan: |_, _| 1,
            },
            TableFsmOpRule {
                op: 1,
                guard: |_, _| Ok(()),
                plan: |_, _| 2,
            },
        ],
        ..SPEC
    };
    assert_eq!(
        duplicate.evaluate(0, 1, &true),
        Err("operation 1 is not declared in FSM table or is ambiguous".into())
    );
}
