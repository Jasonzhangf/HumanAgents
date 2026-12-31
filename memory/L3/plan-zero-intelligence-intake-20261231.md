<!-- project-memory:v1 {"category":"plan","created_at":"","entry_kind":null,"id":"plan-zero-intelligence-intake-20261231","importance":0,"memory_level":3,"review_evidence":[],"review_status":"unreviewed","rule_control":null,"source_refs":[],"tags":["intake","multi-action","zero-intelligence"],"updated_at":""} -->

# 全框架零智力/无刚性绑定审计与多键多动作Intake方案B

贯彻框架零智力、不做刚性绑定原则（方案B）：(1) 移除未绑定 SteerLiveOwnSlot 与默认 ForceSteer，UI 未绑定输入改发 mode=auto；(2) 移除 DirectLocalDispatch 与空/单任务跳过 LLM 逻辑，仅显式 task_id + mode=steer 直达；(3) 移除 TAG_MENTION_FASTPATH_TABLE 与 mentioned_tag_task_ids 正则旁路（保留提示词内 <intake-session-task-tags>）；(4) 升级 IntakeParseResult 支持 actions 多动作数组与 extra_keys，多动作逐项传递各自 directive 并在响应输出 decisions/tasks/extraKeys；(5) 上游失败移除盲猜最新任务降级改为失败关闭；(6) 移除 memory/scan.rs 自由文本子串猜项目。
<!-- project-memory:end -->
