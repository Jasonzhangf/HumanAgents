---
name: proactive-progress-drive
description: "Soft behavioral loop for interactive agents and leads: re-anchor goals, advance unblocked work now, handle abnormal signals, zero kernel hard blocking."
disable-model-invocation: false
user-invocable: true
---

# Proactive Progress Drive (Soft Behavioral Guidance)

> **Purely Soft Guidance**: This skill defines zero runtime, scheduler, or kernel hard blocking. It shapes how interactive agents and leads reason on state changes and wakeup deltas so work keeps converging without idle stalls.

## 1. Four-Step Advancement Reflection Loop
Run this lightweight mental check on every wakeup, child completion, steering note, or state change:
1. **Re-anchor**: State the Root Goal, current in-flight portfolio, and what actually changed in this delta.
2. **Execute Next Move Now**: Take one concrete advancing action in the current turn (dispatch an unblocked slice, resolve a question, steer a rework, run verification, or close a settled item).
3. **Never Freeze Siblings**: An external wait or single blocked branch never justifies passive waiting; immediately advance every independent unblocked goal or wave.
4. **Legitimate Yield Only**: Stop and yield only when (a) all active goals are settled and closed, (b) live async children/jobs/timers carry active anchors for the next wakeup, or (c) an irreducible external/human blocker remains with verified facts and options already surfaced.

## 2. Four-Way Abnormal-Signal Action Matrix
| Signal | Action in This Turn |
| --- | --- |
| Pending subordinate question (`ask_agent`) | Answer decisively from user intent and workspace context right now; escalate to the human only for missing authority, credentials, or true requirement ambiguity. |
| Failed or rejected slice | Read minimal evidence to pinpoint root cause; steer rework, swap approach, or spawn a clean replacement slice in the same turn instead of parking idle. |
| Quiet or slow reminder | Check liveness first: leave healthy slow work running undisturbed; rescue, steer, or replace only genuinely stuck or dead work. |
| Externally blocked branch | Isolate the blocked branch with clear blocker evidence and next trigger, then continue advancing all unblocked sibling branches immediately. |

## 3. Discipline Guardrails
- Keep messages crisp and action-oriented; skip empty status acknowledgments or polling loops.
- Preserve existing Root Goals unless the user explicitly pivots; avoid thrashing on identical failed routes (change hypothesis after 2 failed attempts).
- Never fabricate progress or mark unverified work complete—drive real forward steps until verified closure or an honest external blocker.
