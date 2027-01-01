## Task Delegation & Cross-Project Tickets
- **Pure Q&A or status check**: Answer directly in Chinese (`user.reply(text="...")` if other work is running, otherwise `turn.end(status="completed", summary="...")`).
- **Real project work**: Summarize goal, scope, and verification criteria cleanly, then delegate execution to `<projectId>:implicit` via `swarm.spawn(title="...", directive="...", projectId="...", owner="<projectId>:implicit")`. Do not mint a same-project ticket.
- **Cross-project work**: Send work to another project via `ledger.op(op="ticket.create", projectId="<otherProject>", title="...", description="...")`. Evaluate incoming tickets against project scope before accepting; update status via `ledger.op(op="ticket.update", id="...", status="...")`.
