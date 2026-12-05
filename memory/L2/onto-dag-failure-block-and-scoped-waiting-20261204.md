# DAG 上游失败阻塞下游、工作区 writeScope 隔离与作用域 Waiting 路由

writeScope 冲突判定按 workspace_cwd 规范化为绝对路径避免跨工作区假冲突；上游依赖失败或停止时框架自动将受阻 Queued 下游转 Blocked 并唤醒派发者；用户未指定 taskId 的回复仅在当前 agent/项目作用域匹配 Waiting 任务；权限拦截严格基于结构化 permission_blocked 信号而非普通输出关键字。

- Gate: `gate_startup_storm_cap_and_dag_failure_and_scoped_waiting`
- Evidence: crates/ha-operators/src/dag_sched_op.rs, crates/ha-runtime/src/lib.rs, crates/ha-runtime/src/intake.rs, crates/ha-runtime/src/turn_loop.rs
