Independent deep audit (`{{audit_task_id}}`, covering `{{target_ids}}`) has completed and is handed off to you as the accountable owner of project `{{project_id}}` for cleanup:

## 1. Deep Audit Report
{{audit_report}}

## 2. Cleanup Execution Rules
1. Call `task.op(action="close", taskId="<tid>", outcome="stopped"|"failed", summary="...")` ONLY on tasks classified for cleanup (`CLOSE_CLEANUP`: obsolete, duplicate, superseded, or unrecoverable).
2. NEVER close nodes classified as recoverable (`KEEP_RECOVERABLE`).
3. Finish via `task.op(action="close", outcome="succeeded", summary="...", userReply="...")` reporting the closed and retained task lists to the user in Chinese.
