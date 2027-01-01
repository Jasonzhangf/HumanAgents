---
name: mini-daemon-ops
description: Sample declarative skill bundle for hot-swapping role prompts and operational checklists without restarting humanagent-mini.
---

# Mini-Daemon Operations Skill

## Health & Reload Flow

1. Query `GET /api/health` and `GET /api/declarative/status`.
2. Edit declarative overlay files under `<data_root>/declarative/`.
3. Trigger `POST /api/declarative/reload` and verify revision incremented.
4. Roll back via `POST /api/declarative/rollback` if needed.
