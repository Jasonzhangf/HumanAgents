# Schematic Circuit Netlist

- Repo: .

## Circuit Schematic Table

| Circuit ID | Object / Table | Cold Input | Entry -> Wire Chain -> Exit | Effects | Sealed WASM | Source |
|---|---|---|---|---|---|---|

## Registry & Reuse Metrics

- Registered chips: 126 (L0: 2, L1: 26, L2: 98)  |  Reused step fns: 0  |  1-chip shells: 0  |  Empty cold `()`: 0  |  Circuit-pure files: 169  |  Zero-branch errors: 1

## Zero-Branch Errors

- `HANDWRITTEN_BRANCH_IN_CHIP`: @chip:circuit-pure file 'crates/ha-ui/src/chips/dual_layer_settings_chip.rs:895' contains handwritten 'if' branch; replace with @table:* + pipeline_runtime::operators

## Registry Errors

- `DEAD_REGISTERED_CHIP`: registered chip 'ui_l0_dom_projection' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'ui_l0_view_guard' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'ActorProjectAttributionChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S4DependencyDependentsSelectorChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S4TimerWakeSettlementChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5ToolBatchBudgetAndFileChangeChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'SharedActorRoleChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'SharedFsmTransitionChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'SharedMainSessionClassifierChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'SharedProjectScopeChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'SharedReviewReceiptChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'SharedTaskCardProjectionChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'SharedTaskLifecycleChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'SharedTimeWindowChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'TaskAncestryWalkerChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'UiV2ActionBarCardChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'UiV2BatchTriageListChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'UiV2BentoGridPickerChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'UiV2EndpointAccountChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'UiV2McpPickerChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'UiV2PillTabStripChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'UiV2PlanarGroupListChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'UiV2PresentDeliverableChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'UiV2ProviderModelPickerChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'UiV2SectionFoldChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'UiV2StatusSemanticChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'UiV2TaskActionStripChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'UiV2ToolTraceFoldChip' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S10ProviderCongestionFeedback' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S10ProviderFailover' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S10ProviderSelect' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S11BoardProjection' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S11BugViewProjection' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S11CallChainStallAndLiveStatsPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S11ChatJournalFoldAndDedupePlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S11DeadUpstreamAuditProjection' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S11ExecutionGraph' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S11GraphCriticalPathPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S11GraphSemanticAbstractionPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S11LiveToolStepPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S11MemberDualStatus' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S11ProjectBoard' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S11ProjectOverview' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S11SessionRollbackAndRerunPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S11SubagentMilestonePlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S11UpstreamDepReadinessPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S1PolicyGovernance' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S1WorkspaceCreate' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S2AuditTaskPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S2BugAutoDispatchPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S2BugCreate' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S2BugDispatch' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S2BugTransition' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S2StorageRetentionSweepPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S3InFlightTicketIdsPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S3IncomingTicketReportSettlementPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S3RemoteTicketRecoveryPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S3TicketCreateAdmission' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S3TicketDispatch' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S3TicketSettlement' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S4DeadUpstreamAuditDispatch' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S4DeadUpstreamCleanupHandoff' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S4SwarmTaskSpawn' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S4TaskCloseSettlementPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S4TaskCloseTurn' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S4TaskCreateAdmission' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S4TaskMutation' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S4TaskWakeup' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5AgyContextPreparationPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5CascadeCloseChildrenPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5CheckpointRotationCommitPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5CheckpointRotationResponse' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5DelegatedOutcomeNoticePlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5DelegatedTurnFinishPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5ExplicitSessionConclusionPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5HybridPeerHandoffSettlement' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5LocalBrowserStrategyPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5OwnershipReturnSettlement' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5PiRpcTurnSettlement' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5ReviewAcceptance' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5ReviewTierPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5StaticSystemPromptPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5StepContextBudgetPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5StreamAttemptAdjudicator' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5StreamStepErrorAdjudicator' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5StreamStepOutputAdjudicator' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5StreamStepRoute' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5TaskPathReviewTierPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5TicketDeliveryAcceptancePlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5ToolExecGate' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5ToolSandboxPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5TurnContextPrefixAndResumePlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5TurnContextTailProjectionPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5TurnEndJournalMutationPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S5TurnEndPostCommitPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S6ApprovalResolutionPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S6ChatIntakeRoute' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S6EscalationTriage' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S6InboxIntake' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S6IntakeSettlement' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S7ActiveStallSweepPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S7BootRecoveryPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S7PatrolIngest' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S7UsageTelemetryAggregation' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S8DesignAdmission' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S8DesignDeliverablePlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S8DesignRoundSettlement' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S8MemoryCurationActivationPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S8MemorySettlement' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S8PendingMemoryProjectionAndReviewPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S9BrowserOpPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S9BrowserTakeoverPlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S9ClusterRoute' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S9ProviderErrorIntakePlan' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'S9QqbotInbound' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'UiV2AppShellCircuit' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'UiV2BorderlessStreamCircuit' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'UiV2CeoPulseCkptCircuit' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'UiV2ComposerInjectCircuit' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'UiV2DualLayerSettingsCircuit' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'UiV2ProjectGlobalPanelsCircuit' has no matching circuit, step, or sealed reference
- `DEAD_REGISTERED_CHIP`: registered chip 'UiV2SpaceIndexCircuit' has no matching circuit, step, or sealed reference

## Reuse Errors

- `UNDERUSED_L0_CHIP`: L0 chip 'ui_l0_dom_projection' is reused by 0 circuit(s); minimum fan-in is 2
- `UNDERUSED_L0_CHIP`: L0 chip 'ui_l0_view_guard' is reused by 0 circuit(s); minimum fan-in is 2
