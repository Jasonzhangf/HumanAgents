# 启动自检唤醒责任人、3次防风暴熔断与主动巡航持久化

框架启动自检对比持久化与活跃池，唤醒未交回任务的 current_owner；同一任务若连续 3 次重启中断且无新 checkpoint 推进则自动转 Blocked 交由责任人/人类裁决以防重启风暴。周期巡航由 Agent 通过 patrol.subscribe / patrol.unsubscribe 主动控制并持久化跨重启恢复；框架负责状态异常监控与唤醒，单实例通过 runtime.lock 保护。

- Gate: `gate_startup_storm_cap_and_dag_failure_and_scoped_waiting`
- Evidence: crates/ha-runtime/src/lib.rs, crates/ha-store/src/lib.rs, crates/ha-server/src/main.rs, crates/ha-runtime/tests/ontology_gates.rs
