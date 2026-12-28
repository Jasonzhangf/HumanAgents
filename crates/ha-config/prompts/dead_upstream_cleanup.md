独立深度审计（`{{audit_task_id}}`，覆盖 `{{target_ids}}`）已完成，现转交你作为项目 `{{project_id}}` 负责人执行清理：

## 一、深度审计报告
{{audit_report}}

## 二、清理执行规则
1. 仅对审计报告判定为「可关闭清理」（已过时、重复、被接替或无需恢复）的任务调用 `task.op(action="close", taskId="<tid>", outcome="stopped"|"failed", summary="<引用审计结论>")` 正式关闭；
2. 凡判定为「保留待恢复」的节点严禁误关；
3. 执行完清理后，调用 `task.op(action="close", outcome="succeeded", summary="...", userReply="...")` 向用户汇报实际关闭清单与保留清单。
