//! This consumer is compiled unchanged against both workspace bindings.
use appsdk_table_engine::{
    authorize, decide, decide_json, eval_deny_guards, execute, find_rule, transition, Mode, Step,
    TableFsmDriver, TableFsmEnabledOp, TableFsmOpRule, TableFsmSpec, TransitionRule,
};
use std::ops::ControlFlow;

#[test]
fn only_a_unique_authorized_plan_can_write() {
    use ha_operators::fsm::{table_evaluate_transition, TransitionRule as Edge};
    let mut journal = vec![];
    let mut commit = |rows: &[Edge<u8, u8>]| -> Result<(), String> {
        let next = table_evaluate_transition(0, 1, rows, |_, _| "denied")?;
        journal.push(next);
        Ok(())
    };
    let first = Edge::new(0, 1, 2);
    let changed = Edge::new(0, 1, 3);
    assert_eq!(commit(&[first]), Ok(()));
    assert_eq!(commit(&[changed]), Ok(()));
    assert_eq!(
        commit(&[first, changed]),
        Err("TABLE_RULE_AMBIGUOUS".into())
    );
    assert_eq!(journal, [2, 3]);

    let mut writes = vec![];
    let mut apply = |rows: &[(u8, bool, u8)]| {
        let row = authorize(rows, |r| r.0 == 1, |r| r.1, "denied", |_| Ok(()))?;
        writes.push(row.2);
        Ok(())
    };
    assert_eq!(apply(&[(1, true, 2)]), Ok(()));
    assert_eq!(apply(&[(1, true, 3)]), Ok(()));
    assert_eq!(
        apply(&[(1, true, 4), (1, false, 5)]),
        Err("TABLE_RULE_AMBIGUOUS")
    );
    assert_eq!(apply(&[(1, false, 6)]), Err("denied"));
    assert_eq!(writes, [2, 3]);
}

#[test]
fn cardinality_and_execution_are_explicit() {
    let rows = [(1, "a"), (2, "b"), (1, "c")];
    assert_eq!(find_rule(&rows, |r| r.0 == 3), Ok(None));
    assert_eq!(
        decide(
            &rows,
            Mode::Unique,
            |r| r.0 == 1,
            |_| -> Result<(), _> { panic!("ambiguous plan") }
        ),
        Err("TABLE_RULE_AMBIGUOUS")
    );
    assert_eq!(
        decide(&rows, Mode::Ordered, |r| r.0 == 1, |r| Ok(r.1)),
        Ok(vec!["a"])
    );
    assert_eq!(
        decide(&rows, Mode::All, |r| r.0 == 1, |r| Ok(r.1)),
        Ok(vec!["a", "c"])
    );
    assert_eq!(
        decide_json(r#"{"facts":{"id":1},"rules":[{"when":{"id":1},"plan":2}]}"#),
        Ok("2".into())
    );
    let edge = TransitionRule {
        from: 0,
        op: 1,
        to: 2,
        guard: |_: &()| Ok(()),
    };
    assert_eq!(transition(&[edge], 0, 1, &()), Ok(Some(2)));
    assert_eq!(
        transition(&[edge, edge], 0, 1, &()),
        Err("TABLE_RULE_AMBIGUOUS")
    );
    let steps: &[Step<(), u8, u8>] = &[|_, state| Ok(ControlFlow::Break(state))];
    assert_eq!(execute(steps, &(), 2), Ok(2));
    assert_eq!(
        execute(&steps[..0], &(), 2),
        Err("TABLE_NO_TERMINAL_RESULT".into())
    );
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
    assert_eq!(SPEC.evaluate(0, 1, &false), Err("blocked".into()));
    assert_eq!(SPEC.evaluate(0, 1, &true), Ok(1));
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
    assert_eq!(SPEC.evaluate(2, 1, &true), Err("finished".into()));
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
        Err("TABLE_RULE_AMBIGUOUS".into())
    );
    assert!(duplicate
        .enabled_operations(0, &true)
        .iter()
        .all(|op| !op.enabled));
}
