用户已审阅独立深度审计报告（审计任务 `{{audit_id}}`），决定将任务打回项目负责人继续整改。

## 原审计任务标题
{{orig_title}}
- {{bug_anchor_line}}

## 独立深度审计结论与意见
{{report}}{{user_note}}

## 整改要求
1. 作为项目负责人，请立即逐条核查上述审计发现；
2. 携带有效 `bugIds` 调用 `task.create(taskKind="debug"|"dev", bugIds=[...])` 派发具体修复任务给隐式编排与 worker，在独占 worktree 中完成根因修复与真实入口验证；
3. 通过独立复核并按项目标准流程完成 commit / push 后，再回报用户并关闭本整改任务。
