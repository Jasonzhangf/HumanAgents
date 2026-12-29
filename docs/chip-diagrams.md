## Global State Transition Graph (FSM)

```mermaid
stateDiagram-v2
    M_HeldInputs_S_Idle --> M_HeldInputs_S_Holding: "HeldInputs.PushDown"
    M_HeldInputs_S_Holding --> M_HeldInputs_S_Holding: "HeldInputs.PushDown"
    M_HeldInputs_S_Holding --> M_HeldInputs_S_Idle: "HeldInputs.PopLastUp"
    M_HeldInputs_S_Holding --> M_HeldInputs_S_Holding: "HeldInputs.PopMoreUp"
    M_HeldInputs_S_Idle --> M_HeldInputs_S_Idle: "HeldInputs.ReleaseAll"
    M_HeldInputs_S_Holding --> M_HeldInputs_S_Idle: "HeldInputs.ReleaseAll"
    [*] --> M_McpEventSubscription_S_Connecting
    M_McpEventSubscription_S_Connecting --> M_McpEventSubscription_S_Active: "McpEventSubscription.Activated"
    M_McpEventSubscription_S_Connecting --> M_McpEventSubscription_S_Error: "McpEventSubscription.FatalFailure"
    M_McpEventSubscription_S_Connecting --> M_McpEventSubscription_S_Reconnecting: "McpEventSubscription.TransientFailure"
    M_McpEventSubscription_S_Connecting --> M_McpEventSubscription_S_Terminated: "McpEventSubscription.ServerTerminated"
    M_McpEventSubscription_S_Connecting --> M_McpEventSubscription_S_Paused: "McpEventSubscription.Pause"
    M_McpEventSubscription_S_Connecting --> M_McpEventSubscription_S_Terminated: "McpEventSubscription.Cancel"
    M_McpEventSubscription_S_Active --> M_McpEventSubscription_S_Active: "McpEventSubscription.Activated"
    M_McpEventSubscription_S_Active --> M_McpEventSubscription_S_Reconnecting: "McpEventSubscription.TransientFailure"
    M_McpEventSubscription_S_Active --> M_McpEventSubscription_S_Terminated: "McpEventSubscription.ServerTerminated"
    M_McpEventSubscription_S_Active --> M_McpEventSubscription_S_Paused: "McpEventSubscription.Pause"
    M_McpEventSubscription_S_Active --> M_McpEventSubscription_S_Terminated: "McpEventSubscription.Cancel"
    M_McpEventSubscription_S_Reconnecting --> M_McpEventSubscription_S_Connecting: "McpEventSubscription.Start"
    M_McpEventSubscription_S_Reconnecting --> M_McpEventSubscription_S_Active: "McpEventSubscription.Activated"
    M_McpEventSubscription_S_Reconnecting --> M_McpEventSubscription_S_Reconnecting: "McpEventSubscription.TransientFailure"
    M_McpEventSubscription_S_Reconnecting --> M_McpEventSubscription_S_Terminated: "McpEventSubscription.ServerTerminated"
    M_McpEventSubscription_S_Reconnecting --> M_McpEventSubscription_S_Paused: "McpEventSubscription.Pause"
    M_McpEventSubscription_S_Reconnecting --> M_McpEventSubscription_S_Terminated: "McpEventSubscription.Cancel"
    M_McpEventSubscription_S_Paused --> M_McpEventSubscription_S_Connecting: "McpEventSubscription.Resume"
    M_McpEventSubscription_S_Paused --> M_McpEventSubscription_S_Terminated: "McpEventSubscription.Cancel"
    M_McpEventSubscription_S_Error --> M_McpEventSubscription_S_Connecting: "McpEventSubscription.Resume"
    M_McpEventSubscription_S_Error --> M_McpEventSubscription_S_Paused: "McpEventSubscription.Pause"
    M_McpEventSubscription_S_Error --> M_McpEventSubscription_S_Terminated: "McpEventSubscription.Cancel"
    M_McpEventSubscription_S_Terminated --> M_McpEventSubscription_S_Connecting: "McpEventSubscription.Resume"
    [*] --> M_CircuitBreaker_S_Unknown
    M_CircuitBreaker_S_Unknown --> M_CircuitBreaker_S_Unknown: "CircuitBreaker.RouteRequest, false, false)"
    M_CircuitBreaker_S_Unknown --> M_CircuitBreaker_S_Unknown: "CircuitBreaker.RouteRequest, false, true)"
    M_CircuitBreaker_S_Unknown --> M_CircuitBreaker_S_Unknown: "CircuitBreaker.RouteRequest, true, false)"
    M_CircuitBreaker_S_Unknown --> M_CircuitBreaker_S_Unknown: "CircuitBreaker.RouteRequest, true, true)"
    M_CircuitBreaker_S_Unknown --> M_CircuitBreaker_S_Healthy: "CircuitBreaker.RecordSuccess, false, false)"
    M_CircuitBreaker_S_Unknown --> M_CircuitBreaker_S_Healthy: "CircuitBreaker.RecordSuccess, false, true)"
    M_CircuitBreaker_S_Unknown --> M_CircuitBreaker_S_Healthy: "CircuitBreaker.RecordSuccess, true, false)"
    M_CircuitBreaker_S_Unknown --> M_CircuitBreaker_S_Healthy: "CircuitBreaker.RecordSuccess, true, true)"
    M_CircuitBreaker_S_Unknown --> M_CircuitBreaker_S_Degraded: "CircuitBreaker.RecordFailure, false, false)"
    M_CircuitBreaker_S_Unknown --> M_CircuitBreaker_S_Degraded: "CircuitBreaker.RecordFailure, false, true)"
    M_CircuitBreaker_S_Unknown --> M_CircuitBreaker_S_Open: "CircuitBreaker.RecordFailure, true, false)"
    M_CircuitBreaker_S_Unknown --> M_CircuitBreaker_S_HalfOpen: "CircuitBreaker.RecordFailure, true, true)"
    M_CircuitBreaker_S_Unknown --> M_CircuitBreaker_S_Unknown: "CircuitBreaker.ResetToUnknown, false, false)"
    M_CircuitBreaker_S_Unknown --> M_CircuitBreaker_S_Unknown: "CircuitBreaker.ResetToUnknown, false, true)"
    M_CircuitBreaker_S_Unknown --> M_CircuitBreaker_S_Unknown: "CircuitBreaker.ResetToUnknown, true, false)"
    M_CircuitBreaker_S_Unknown --> M_CircuitBreaker_S_Unknown: "CircuitBreaker.ResetToUnknown, true, true)"
    M_CircuitBreaker_S_Healthy --> M_CircuitBreaker_S_Healthy: "CircuitBreaker.RouteRequest, false, false)"
    M_CircuitBreaker_S_Healthy --> M_CircuitBreaker_S_Healthy: "CircuitBreaker.RouteRequest, false, true)"
    M_CircuitBreaker_S_Healthy --> M_CircuitBreaker_S_Healthy: "CircuitBreaker.RouteRequest, true, false)"
    M_CircuitBreaker_S_Healthy --> M_CircuitBreaker_S_Healthy: "CircuitBreaker.RouteRequest, true, true)"
    M_CircuitBreaker_S_Healthy --> M_CircuitBreaker_S_Healthy: "CircuitBreaker.RecordSuccess, false, false)"
    M_CircuitBreaker_S_Healthy --> M_CircuitBreaker_S_Healthy: "CircuitBreaker.RecordSuccess, false, true)"
    M_CircuitBreaker_S_Healthy --> M_CircuitBreaker_S_Healthy: "CircuitBreaker.RecordSuccess, true, false)"
    M_CircuitBreaker_S_Healthy --> M_CircuitBreaker_S_Healthy: "CircuitBreaker.RecordSuccess, true, true)"
    M_CircuitBreaker_S_Healthy --> M_CircuitBreaker_S_Degraded: "CircuitBreaker.RecordFailure, false, false)"
    M_CircuitBreaker_S_Healthy --> M_CircuitBreaker_S_Degraded: "CircuitBreaker.RecordFailure, false, true)"
    M_CircuitBreaker_S_Healthy --> M_CircuitBreaker_S_Open: "CircuitBreaker.RecordFailure, true, false)"
    M_CircuitBreaker_S_Healthy --> M_CircuitBreaker_S_HalfOpen: "CircuitBreaker.RecordFailure, true, true)"
    M_CircuitBreaker_S_Healthy --> M_CircuitBreaker_S_Unknown: "CircuitBreaker.ResetToUnknown, false, false)"
    M_CircuitBreaker_S_Healthy --> M_CircuitBreaker_S_Unknown: "CircuitBreaker.ResetToUnknown, false, true)"
    M_CircuitBreaker_S_Healthy --> M_CircuitBreaker_S_Unknown: "CircuitBreaker.ResetToUnknown, true, false)"
    M_CircuitBreaker_S_Healthy --> M_CircuitBreaker_S_Unknown: "CircuitBreaker.ResetToUnknown, true, true)"
    M_CircuitBreaker_S_Degraded --> M_CircuitBreaker_S_Degraded: "CircuitBreaker.RouteRequest, false, false)"
    M_CircuitBreaker_S_Degraded --> M_CircuitBreaker_S_Degraded: "CircuitBreaker.RouteRequest, false, true)"
    M_CircuitBreaker_S_Degraded --> M_CircuitBreaker_S_Degraded: "CircuitBreaker.RouteRequest, true, false)"
    M_CircuitBreaker_S_Degraded --> M_CircuitBreaker_S_Degraded: "CircuitBreaker.RouteRequest, true, true)"
    M_CircuitBreaker_S_Degraded --> M_CircuitBreaker_S_Healthy: "CircuitBreaker.RecordSuccess, false, false)"
    M_CircuitBreaker_S_Degraded --> M_CircuitBreaker_S_Healthy: "CircuitBreaker.RecordSuccess, false, true)"
    M_CircuitBreaker_S_Degraded --> M_CircuitBreaker_S_Healthy: "CircuitBreaker.RecordSuccess, true, false)"
    M_CircuitBreaker_S_Degraded --> M_CircuitBreaker_S_Healthy: "CircuitBreaker.RecordSuccess, true, true)"
    M_CircuitBreaker_S_Degraded --> M_CircuitBreaker_S_Degraded: "CircuitBreaker.RecordFailure, false, false)"
    M_CircuitBreaker_S_Degraded --> M_CircuitBreaker_S_Degraded: "CircuitBreaker.RecordFailure, false, true)"
    M_CircuitBreaker_S_Degraded --> M_CircuitBreaker_S_Open: "CircuitBreaker.RecordFailure, true, false)"
    M_CircuitBreaker_S_Degraded --> M_CircuitBreaker_S_HalfOpen: "CircuitBreaker.RecordFailure, true, true)"
    M_CircuitBreaker_S_Degraded --> M_CircuitBreaker_S_Unknown: "CircuitBreaker.ResetToUnknown, false, false)"
    M_CircuitBreaker_S_Degraded --> M_CircuitBreaker_S_Unknown: "CircuitBreaker.ResetToUnknown, false, true)"
    M_CircuitBreaker_S_Degraded --> M_CircuitBreaker_S_Unknown: "CircuitBreaker.ResetToUnknown, true, false)"
    M_CircuitBreaker_S_Degraded --> M_CircuitBreaker_S_Unknown: "CircuitBreaker.ResetToUnknown, true, true)"
    M_CircuitBreaker_S_Open --> M_CircuitBreaker_S_Healthy: "CircuitBreaker.RecordSuccess, false, false)"
    M_CircuitBreaker_S_Open --> M_CircuitBreaker_S_Healthy: "CircuitBreaker.RecordSuccess, false, true)"
    M_CircuitBreaker_S_Open --> M_CircuitBreaker_S_Healthy: "CircuitBreaker.RecordSuccess, true, false)"
    M_CircuitBreaker_S_Open --> M_CircuitBreaker_S_Healthy: "CircuitBreaker.RecordSuccess, true, true)"
    M_CircuitBreaker_S_Open --> M_CircuitBreaker_S_Degraded: "CircuitBreaker.RecordFailure, false, false)"
    M_CircuitBreaker_S_Open --> M_CircuitBreaker_S_Degraded: "CircuitBreaker.RecordFailure, false, true)"
    M_CircuitBreaker_S_Open --> M_CircuitBreaker_S_Open: "CircuitBreaker.RecordFailure, true, false)"
    M_CircuitBreaker_S_Open --> M_CircuitBreaker_S_HalfOpen: "CircuitBreaker.RecordFailure, true, true)"
    M_CircuitBreaker_S_Open --> M_CircuitBreaker_S_Open: "CircuitBreaker.ProbeCooldown, false, false)"
    M_CircuitBreaker_S_Open --> M_CircuitBreaker_S_HalfOpen: "CircuitBreaker.ProbeCooldown, false, true)"
    M_CircuitBreaker_S_Open --> M_CircuitBreaker_S_Open: "CircuitBreaker.ProbeCooldown, true, false)"
    M_CircuitBreaker_S_Open --> M_CircuitBreaker_S_HalfOpen: "CircuitBreaker.ProbeCooldown, true, true)"
    M_CircuitBreaker_S_Open --> M_CircuitBreaker_S_Unknown: "CircuitBreaker.ResetToUnknown, false, false)"
    M_CircuitBreaker_S_Open --> M_CircuitBreaker_S_Unknown: "CircuitBreaker.ResetToUnknown, false, true)"
    M_CircuitBreaker_S_Open --> M_CircuitBreaker_S_Unknown: "CircuitBreaker.ResetToUnknown, true, false)"
    M_CircuitBreaker_S_Open --> M_CircuitBreaker_S_Unknown: "CircuitBreaker.ResetToUnknown, true, true)"
    M_CircuitBreaker_S_HalfOpen --> M_CircuitBreaker_S_HalfOpen: "CircuitBreaker.RouteRequest, false, false)"
    M_CircuitBreaker_S_HalfOpen --> M_CircuitBreaker_S_HalfOpen: "CircuitBreaker.RouteRequest, false, true)"
    M_CircuitBreaker_S_HalfOpen --> M_CircuitBreaker_S_HalfOpen: "CircuitBreaker.RouteRequest, true, false)"
    M_CircuitBreaker_S_HalfOpen --> M_CircuitBreaker_S_HalfOpen: "CircuitBreaker.RouteRequest, true, true)"
    M_CircuitBreaker_S_HalfOpen --> M_CircuitBreaker_S_Healthy: "CircuitBreaker.RecordSuccess, false, false)"
    M_CircuitBreaker_S_HalfOpen --> M_CircuitBreaker_S_Healthy: "CircuitBreaker.RecordSuccess, false, true)"
    M_CircuitBreaker_S_HalfOpen --> M_CircuitBreaker_S_Healthy: "CircuitBreaker.RecordSuccess, true, false)"
    M_CircuitBreaker_S_HalfOpen --> M_CircuitBreaker_S_Healthy: "CircuitBreaker.RecordSuccess, true, true)"
    M_CircuitBreaker_S_HalfOpen --> M_CircuitBreaker_S_Degraded: "CircuitBreaker.RecordFailure, false, false)"
    M_CircuitBreaker_S_HalfOpen --> M_CircuitBreaker_S_Degraded: "CircuitBreaker.RecordFailure, false, true)"
    M_CircuitBreaker_S_HalfOpen --> M_CircuitBreaker_S_Open: "CircuitBreaker.RecordFailure, true, false)"
    M_CircuitBreaker_S_HalfOpen --> M_CircuitBreaker_S_HalfOpen: "CircuitBreaker.RecordFailure, true, true)"
    M_CircuitBreaker_S_HalfOpen --> M_CircuitBreaker_S_Unknown: "CircuitBreaker.ResetToUnknown, false, false)"
    M_CircuitBreaker_S_HalfOpen --> M_CircuitBreaker_S_Unknown: "CircuitBreaker.ResetToUnknown, false, true)"
    M_CircuitBreaker_S_HalfOpen --> M_CircuitBreaker_S_Unknown: "CircuitBreaker.ResetToUnknown, true, false)"
    M_CircuitBreaker_S_HalfOpen --> M_CircuitBreaker_S_Unknown: "CircuitBreaker.ResetToUnknown, true, true)"
    [*] --> M_CrossMachineTicket_S_Dispatched
    M_CrossMachineTicket_S_Dispatched --> M_CrossMachineTicket_S_Accepted: "CrossMachineTicket.Accept"
    M_CrossMachineTicket_S_Dispatched --> M_CrossMachineTicket_S_Completed: "CrossMachineTicket.Complete"
    M_CrossMachineTicket_S_Dispatched --> M_CrossMachineTicket_S_Blocked: "CrossMachineTicket.Block"
    M_CrossMachineTicket_S_Accepted --> M_CrossMachineTicket_S_Completed: "CrossMachineTicket.Complete"
    M_CrossMachineTicket_S_Accepted --> M_CrossMachineTicket_S_Blocked: "CrossMachineTicket.Block"
    M_CrossMachineTicket_S_Blocked --> M_CrossMachineTicket_S_Completed: "CrossMachineTicket.Complete"
    M_CrossMachineTicket_S_Blocked --> M_CrossMachineTicket_S_Blocked: "CrossMachineTicket.Block"
    M_CrossMachineTicket_S_Completed --> [*]
    [*] --> M_ConnectionRouteState_S_Unknown
    M_ConnectionRouteState_S_Unknown --> M_ConnectionRouteState_S_Probing: "ConnectionRouteState.StartProbe"
    M_ConnectionRouteState_S_Unknown --> M_ConnectionRouteState_S_Healthy: "ConnectionRouteState.ProbeSucceeded"
    M_ConnectionRouteState_S_Unknown --> M_ConnectionRouteState_S_Healthy: "ConnectionRouteState.RequestSucceeded"
    M_ConnectionRouteState_S_Unknown --> M_ConnectionRouteState_S_Failed: "ConnectionRouteState.ProbeFailed"
    M_ConnectionRouteState_S_Unknown --> M_ConnectionRouteState_S_Degraded: "ConnectionRouteState.RequestFailed"
    M_ConnectionRouteState_S_Probing --> M_ConnectionRouteState_S_Healthy: "ConnectionRouteState.ProbeSucceeded"
    M_ConnectionRouteState_S_Probing --> M_ConnectionRouteState_S_Failed: "ConnectionRouteState.ProbeFailed"
    M_ConnectionRouteState_S_Healthy --> M_ConnectionRouteState_S_Probing: "ConnectionRouteState.StartProbe"
    M_ConnectionRouteState_S_Healthy --> M_ConnectionRouteState_S_Healthy: "ConnectionRouteState.ProbeSucceeded"
    M_ConnectionRouteState_S_Healthy --> M_ConnectionRouteState_S_Healthy: "ConnectionRouteState.RequestSucceeded"
    M_ConnectionRouteState_S_Healthy --> M_ConnectionRouteState_S_Degraded: "ConnectionRouteState.RequestFailed"
    M_ConnectionRouteState_S_Healthy --> M_ConnectionRouteState_S_Failed: "ConnectionRouteState.ProbeFailed"
    M_ConnectionRouteState_S_Degraded --> M_ConnectionRouteState_S_Probing: "ConnectionRouteState.StartProbe"
    M_ConnectionRouteState_S_Degraded --> M_ConnectionRouteState_S_Healthy: "ConnectionRouteState.ProbeSucceeded"
    M_ConnectionRouteState_S_Degraded --> M_ConnectionRouteState_S_Healthy: "ConnectionRouteState.RequestSucceeded"
    M_ConnectionRouteState_S_Degraded --> M_ConnectionRouteState_S_Failed: "ConnectionRouteState.RequestFailed"
    M_ConnectionRouteState_S_Degraded --> M_ConnectionRouteState_S_Failed: "ConnectionRouteState.ProbeFailed"
    M_ConnectionRouteState_S_Degraded --> M_ConnectionRouteState_S_Unknown: "ConnectionRouteState.CooldownExpired"
    M_ConnectionRouteState_S_Failed --> M_ConnectionRouteState_S_Probing: "ConnectionRouteState.StartProbe"
    M_ConnectionRouteState_S_Failed --> M_ConnectionRouteState_S_Healthy: "ConnectionRouteState.ProbeSucceeded"
    M_ConnectionRouteState_S_Failed --> M_ConnectionRouteState_S_Healthy: "ConnectionRouteState.RequestSucceeded"
    M_ConnectionRouteState_S_Failed --> M_ConnectionRouteState_S_Failed: "ConnectionRouteState.ProbeFailed"
    M_ConnectionRouteState_S_Failed --> M_ConnectionRouteState_S_Failed: "ConnectionRouteState.RequestFailed"
    M_ConnectionRouteState_S_Failed --> M_ConnectionRouteState_S_Unknown: "ConnectionRouteState.CooldownExpired"
    M_ConnectionRouteState_S_Unknown --> M_ConnectionRouteState_S_Unknown: "ConnectionRouteState.Reset"
    M_ConnectionRouteState_S_Probing --> M_ConnectionRouteState_S_Unknown: "ConnectionRouteState.Reset"
    M_ConnectionRouteState_S_Healthy --> M_ConnectionRouteState_S_Unknown: "ConnectionRouteState.Reset"
    M_ConnectionRouteState_S_Degraded --> M_ConnectionRouteState_S_Unknown: "ConnectionRouteState.Reset"
    M_ConnectionRouteState_S_Failed --> M_ConnectionRouteState_S_Unknown: "ConnectionRouteState.Reset"
    [*] --> M_DynamicPlugin_S_Pending
    [*] --> M_DynamicPlugin_S_Staged
    M_DynamicPlugin_S_Pending --> M_DynamicPlugin_S_Loading: "DynamicPlugin.StartLoad"
    M_DynamicPlugin_S_Pending --> M_DynamicPlugin_S_Unloading: "DynamicPlugin.BeginUnload"
    M_DynamicPlugin_S_Pending --> M_DynamicPlugin_S_Disposed: "DynamicPlugin.Dispose"
    M_DynamicPlugin_S_Pending --> M_DynamicPlugin_S_Failed: "DynamicPlugin.Fail"
    M_DynamicPlugin_S_Loading --> M_DynamicPlugin_S_Active: "DynamicPlugin.Activate"
    M_DynamicPlugin_S_Loading --> M_DynamicPlugin_S_Unloading: "DynamicPlugin.BeginUnload"
    M_DynamicPlugin_S_Loading --> M_DynamicPlugin_S_Failed: "DynamicPlugin.Fail"
    M_DynamicPlugin_S_Active --> M_DynamicPlugin_S_Draining: "DynamicPlugin.BeginDrain"
    M_DynamicPlugin_S_Active --> M_DynamicPlugin_S_Unloading: "DynamicPlugin.BeginUnload"
    M_DynamicPlugin_S_Active --> M_DynamicPlugin_S_Failed: "DynamicPlugin.Fail"
    M_DynamicPlugin_S_Active --> M_DynamicPlugin_S_Pending: "DynamicPlugin.ResetPending"
    M_DynamicPlugin_S_Draining --> M_DynamicPlugin_S_Unloading: "DynamicPlugin.BeginUnload"
    M_DynamicPlugin_S_Draining --> M_DynamicPlugin_S_Disposed: "DynamicPlugin.Dispose"
    M_DynamicPlugin_S_Draining --> M_DynamicPlugin_S_Failed: "DynamicPlugin.Fail"
    M_DynamicPlugin_S_Draining --> M_DynamicPlugin_S_Pending: "DynamicPlugin.ResetPending"
    M_DynamicPlugin_S_Unloading --> M_DynamicPlugin_S_Disposed: "DynamicPlugin.Dispose"
    M_DynamicPlugin_S_Unloading --> M_DynamicPlugin_S_Failed: "DynamicPlugin.Fail"
    M_DynamicPlugin_S_Disposed --> M_DynamicPlugin_S_Pending: "DynamicPlugin.ResetPending"
    M_DynamicPlugin_S_Failed --> M_DynamicPlugin_S_Unloading: "DynamicPlugin.BeginUnload"
    M_DynamicPlugin_S_Failed --> M_DynamicPlugin_S_Disposed: "DynamicPlugin.Dispose"
    M_DynamicPlugin_S_Failed --> M_DynamicPlugin_S_Pending: "DynamicPlugin.ResetPending"
    M_DynamicPlugin_S_Staged --> M_DynamicPlugin_S_Rehearsing: "DynamicPlugin.BeginRehearsal"
    M_DynamicPlugin_S_Staged --> M_DynamicPlugin_S_Quarantined: "DynamicPlugin.Quarantine"
    M_DynamicPlugin_S_Rehearsing --> M_DynamicPlugin_S_ReadyToPromote: "DynamicPlugin.RehearsalPassed"
    M_DynamicPlugin_S_Rehearsing --> M_DynamicPlugin_S_RolledBack: "DynamicPlugin.RehearsalFailed"
    M_DynamicPlugin_S_Rehearsing --> M_DynamicPlugin_S_Quarantined: "DynamicPlugin.Quarantine"
    M_DynamicPlugin_S_ReadyToPromote --> M_DynamicPlugin_S_Draining: "DynamicPlugin.Promote"
    M_DynamicPlugin_S_ReadyToPromote --> M_DynamicPlugin_S_Rehearsing: "DynamicPlugin.BeginRehearsal"
    M_DynamicPlugin_S_ReadyToPromote --> M_DynamicPlugin_S_RolledBack: "DynamicPlugin.Rollback"
    M_DynamicPlugin_S_ReadyToPromote --> M_DynamicPlugin_S_Quarantined: "DynamicPlugin.Quarantine"
    M_DynamicPlugin_S_Draining --> M_DynamicPlugin_S_Observing: "DynamicPlugin.DrainCompleted"
    M_DynamicPlugin_S_Draining --> M_DynamicPlugin_S_RolledBack: "DynamicPlugin.Rollback"
    M_DynamicPlugin_S_Draining --> M_DynamicPlugin_S_RolledBack: "DynamicPlugin.TripCircuit"
    M_DynamicPlugin_S_Draining --> M_DynamicPlugin_S_Quarantined: "DynamicPlugin.Quarantine"
    M_DynamicPlugin_S_Observing --> M_DynamicPlugin_S_Lkg: "DynamicPlugin.ConfirmLkg"
    M_DynamicPlugin_S_Observing --> M_DynamicPlugin_S_RolledBack: "DynamicPlugin.TripCircuit"
    M_DynamicPlugin_S_Observing --> M_DynamicPlugin_S_RolledBack: "DynamicPlugin.Rollback"
    M_DynamicPlugin_S_Observing --> M_DynamicPlugin_S_Quarantined: "DynamicPlugin.Quarantine"
    M_DynamicPlugin_S_Lkg --> M_DynamicPlugin_S_Rehearsing: "DynamicPlugin.BeginRehearsal"
    M_DynamicPlugin_S_Lkg --> M_DynamicPlugin_S_RolledBack: "DynamicPlugin.Rollback"
    M_DynamicPlugin_S_Lkg --> M_DynamicPlugin_S_RolledBack: "DynamicPlugin.TripCircuit"
    M_DynamicPlugin_S_Lkg --> M_DynamicPlugin_S_Quarantined: "DynamicPlugin.Quarantine"
    M_DynamicPlugin_S_RolledBack --> M_DynamicPlugin_S_Rehearsing: "DynamicPlugin.BeginRehearsal"
    M_DynamicPlugin_S_RolledBack --> M_DynamicPlugin_S_Quarantined: "DynamicPlugin.Quarantine"
    M_DynamicPlugin_S_Quarantined --> M_DynamicPlugin_S_Rehearsing: "DynamicPlugin.BeginRehearsal"
    [*] --> M_DesignRound_S_Authoring
    [*] --> M_DesignRound_S_Failed
    M_DesignRound_S_Authoring --> M_DesignRound_S_Reviewing: "DesignRound.BeginReview"
    M_DesignRound_S_Reviewing --> M_DesignRound_S_Reviewing: "DesignRound.BeginReview"
    M_DesignRound_S_Failed --> M_DesignRound_S_Reviewing: "DesignRound.BeginReview"
    M_DesignRound_S_Authoring --> M_DesignRound_S_Failed: "DesignRound.Fail"
    M_DesignRound_S_Reviewing --> M_DesignRound_S_Completed: "DesignRound.Complete"
    M_DesignRound_S_Reviewing --> M_DesignRound_S_Failed: "DesignRound.Fail"
    M_DesignRound_S_Completed --> [*]
    M_DesignRound_S_Failed --> [*]
    M_PatrolEvent_S_Ok --> M_PatrolEvent_S_Ok: "PatrolEvent.ReportOk"
    M_PatrolEvent_S_Ok --> M_PatrolEvent_S_Alert: "PatrolEvent.ReportAlert"
    M_PatrolEvent_S_Alert --> M_PatrolEvent_S_Ok: "PatrolEvent.ReportOk"
    M_PatrolEvent_S_Alert --> M_PatrolEvent_S_Alert: "PatrolEvent.ReportAlert"
    M_BrowserArbitrator_S_AgentIdle --> M_BrowserArbitrator_S_AgentInFlight: "BrowserArbitrator.BeginAgentOp"
    M_BrowserArbitrator_S_AgentIdle --> M_BrowserArbitrator_S_AgentIdle: "BrowserArbitrator.FinishAgentOp"
    M_BrowserArbitrator_S_AgentIdle --> M_BrowserArbitrator_S_HumanControl: "BrowserArbitrator.RequestHumanTakeover"
    M_BrowserArbitrator_S_AgentIdle --> M_BrowserArbitrator_S_AgentIdle: "BrowserArbitrator.ReleaseToAgent"
    M_BrowserArbitrator_S_AgentIdle --> M_BrowserArbitrator_S_AgentIdle: "BrowserArbitrator.CancelTakeover"
    M_BrowserArbitrator_S_AgentInFlight --> M_BrowserArbitrator_S_AgentIdle: "BrowserArbitrator.FinishAgentOp"
    M_BrowserArbitrator_S_AgentInFlight --> M_BrowserArbitrator_S_TakeoverPending: "BrowserArbitrator.RequestHumanTakeover"
    M_BrowserArbitrator_S_AgentInFlight --> M_BrowserArbitrator_S_AgentInFlight: "BrowserArbitrator.ReleaseToAgent"
    M_BrowserArbitrator_S_AgentInFlight --> M_BrowserArbitrator_S_AgentInFlight: "BrowserArbitrator.CancelTakeover"
    M_BrowserArbitrator_S_TakeoverPending --> M_BrowserArbitrator_S_HumanControl: "BrowserArbitrator.FinishAgentOp"
    M_BrowserArbitrator_S_TakeoverPending --> M_BrowserArbitrator_S_TakeoverPending: "BrowserArbitrator.RequestHumanTakeover"
    M_BrowserArbitrator_S_TakeoverPending --> M_BrowserArbitrator_S_AgentInFlight: "BrowserArbitrator.ReleaseToAgent"
    M_BrowserArbitrator_S_TakeoverPending --> M_BrowserArbitrator_S_AgentInFlight: "BrowserArbitrator.CancelTakeover"
    M_BrowserArbitrator_S_HumanControl --> M_BrowserArbitrator_S_HumanControl: "BrowserArbitrator.FinishAgentOp"
    M_BrowserArbitrator_S_HumanControl --> M_BrowserArbitrator_S_HumanControl: "BrowserArbitrator.RequestHumanTakeover"
    M_BrowserArbitrator_S_HumanControl --> M_BrowserArbitrator_S_AgentIdle: "BrowserArbitrator.ReleaseToAgent"
    M_BrowserArbitrator_S_HumanControl --> M_BrowserArbitrator_S_AgentIdle: "BrowserArbitrator.CancelTakeover"
    M_Gateway_S_Stopped --> M_Gateway_S_Starting: "Gateway.Start"
    M_Gateway_S_Stopped --> M_Gateway_S_Stopped: "Gateway.Stop"
    M_Gateway_S_Starting --> M_Gateway_S_Ready: "Gateway.MarkReady"
    M_Gateway_S_Starting --> M_Gateway_S_Reconnecting: "Gateway.MarkReconnecting"
    M_Gateway_S_Starting --> M_Gateway_S_Error: "Gateway.MarkError"
    M_Gateway_S_Starting --> M_Gateway_S_Stopped: "Gateway.Stop"
    M_Gateway_S_Ready --> M_Gateway_S_Ready: "Gateway.MarkReady"
    M_Gateway_S_Ready --> M_Gateway_S_Reconnecting: "Gateway.MarkReconnecting"
    M_Gateway_S_Ready --> M_Gateway_S_Error: "Gateway.MarkError"
    M_Gateway_S_Ready --> M_Gateway_S_Stopped: "Gateway.Stop"
    M_Gateway_S_Reconnecting --> M_Gateway_S_Ready: "Gateway.MarkReady"
    M_Gateway_S_Reconnecting --> M_Gateway_S_Reconnecting: "Gateway.MarkReconnecting"
    M_Gateway_S_Reconnecting --> M_Gateway_S_Error: "Gateway.MarkError"
    M_Gateway_S_Reconnecting --> M_Gateway_S_Stopped: "Gateway.Stop"
    M_Gateway_S_Error --> M_Gateway_S_Ready: "Gateway.MarkReady"
    M_Gateway_S_Error --> M_Gateway_S_Reconnecting: "Gateway.MarkReconnecting"
    M_Gateway_S_Error --> M_Gateway_S_Error: "Gateway.MarkError"
    M_Gateway_S_Error --> M_Gateway_S_Stopped: "Gateway.Stop"
    [*] --> M_ErrorHandling_S_Escalating
    [*] --> M_ErrorHandling_S_Idle
    [*] --> M_ErrorHandling_S_ToolBreakerTripped
    [*] --> M_ErrorHandling_S_Unknown
    M_ErrorHandling_S_Idle --> M_ErrorHandling_S_Retrying: "ErrorHandling.Retry"
    M_ErrorHandling_S_Retrying --> M_ErrorHandling_S_Retrying: "ErrorHandling.Retry"
    M_ErrorHandling_S_Idle --> M_ErrorHandling_S_FailingOver: "ErrorHandling.Failover"
    M_ErrorHandling_S_Retrying --> M_ErrorHandling_S_FailingOver: "ErrorHandling.Failover"
    M_ErrorHandling_S_FailingOver --> M_ErrorHandling_S_FailingOver: "ErrorHandling.Failover"
    M_ErrorHandling_S_ToolBreakerTripped --> M_ErrorHandling_S_Idle: "ErrorHandling.InjectToolBreakerNudge"
    M_ErrorHandling_S_Escalating --> M_ErrorHandling_S_TerminalFailed: "ErrorHandling.EscalateToCeoAndParent"
    M_ErrorHandling_S_Retrying --> M_ErrorHandling_S_TerminalFailed: "ErrorHandling.EscalateToCeoAndParent"
    M_ErrorHandling_S_FailingOver --> M_ErrorHandling_S_TerminalFailed: "ErrorHandling.EscalateToCeoAndParent"
    M_ErrorHandling_S_Escalating --> M_ErrorHandling_S_DeferredClosed: "ErrorHandling.DeferMemoryFailure"
    M_ErrorHandling_S_Retrying --> M_ErrorHandling_S_DeferredClosed: "ErrorHandling.DeferMemoryFailure"
    M_ErrorHandling_S_FailingOver --> M_ErrorHandling_S_DeferredClosed: "ErrorHandling.DeferMemoryFailure"
    M_ErrorHandling_S_Idle --> M_ErrorHandling_S_Aborted: "ErrorHandling.Abort"
    M_ErrorHandling_S_Retrying --> M_ErrorHandling_S_Aborted: "ErrorHandling.Abort"
    M_ErrorHandling_S_FailingOver --> M_ErrorHandling_S_Aborted: "ErrorHandling.Abort"
    M_ErrorHandling_S_ToolBreakerTripped --> M_ErrorHandling_S_Aborted: "ErrorHandling.Abort"
    M_ErrorHandling_S_Escalating --> M_ErrorHandling_S_Aborted: "ErrorHandling.Abort"
    M_ErrorHandling_S_Escalating --> M_ErrorHandling_S_TerminalFailed: "ErrorHandling.FailTerminal"
    M_ErrorHandling_S_TerminalFailed --> M_ErrorHandling_S_TerminalFailed: "ErrorHandling.FailTerminal"
    M_ErrorHandling_S_Unknown --> M_ErrorHandling_S_TerminalFailed: "ErrorHandling.FailTerminal"
    M_ErrorHandling_S_Aborted --> [*]
    M_ErrorHandling_S_DeferredClosed --> [*]
    M_ErrorHandling_S_TerminalFailed --> [*]
    [*] --> M_HotOverrideAsset_S_Disabled
    M_HotOverrideAsset_S_Disabled --> M_HotOverrideAsset_S_Active: "HotOverrideAsset.Activate"
    M_HotOverrideAsset_S_Disabled --> M_HotOverrideAsset_S_Verifying: "HotOverrideAsset.EnterVerify"
    M_HotOverrideAsset_S_Disabled --> M_HotOverrideAsset_S_Disabled: "HotOverrideAsset.Disable"
    M_HotOverrideAsset_S_Disabled --> M_HotOverrideAsset_S_RolledBack: "HotOverrideAsset.Rollback"
    M_HotOverrideAsset_S_Active --> M_HotOverrideAsset_S_Active: "HotOverrideAsset.Activate"
    M_HotOverrideAsset_S_Active --> M_HotOverrideAsset_S_Verifying: "HotOverrideAsset.EnterVerify"
    M_HotOverrideAsset_S_Active --> M_HotOverrideAsset_S_Active: "HotOverrideAsset.RecordSuccess"
    M_HotOverrideAsset_S_Active --> M_HotOverrideAsset_S_Active: "HotOverrideAsset.RecordFailure"
    M_HotOverrideAsset_S_Active --> M_HotOverrideAsset_S_CircuitBroken: "HotOverrideAsset.TripCircuit"
    M_HotOverrideAsset_S_Active --> M_HotOverrideAsset_S_RolledBack: "HotOverrideAsset.Rollback"
    M_HotOverrideAsset_S_Active --> M_HotOverrideAsset_S_Disabled: "HotOverrideAsset.Disable"
    M_HotOverrideAsset_S_Verifying --> M_HotOverrideAsset_S_Active: "HotOverrideAsset.Confirm"
    M_HotOverrideAsset_S_Verifying --> M_HotOverrideAsset_S_Active: "HotOverrideAsset.Activate"
    M_HotOverrideAsset_S_Verifying --> M_HotOverrideAsset_S_Verifying: "HotOverrideAsset.RecordSuccess"
    M_HotOverrideAsset_S_Verifying --> M_HotOverrideAsset_S_Verifying: "HotOverrideAsset.RecordFailure"
    M_HotOverrideAsset_S_Verifying --> M_HotOverrideAsset_S_CircuitBroken: "HotOverrideAsset.TripCircuit"
    M_HotOverrideAsset_S_Verifying --> M_HotOverrideAsset_S_RolledBack: "HotOverrideAsset.Rollback"
    M_HotOverrideAsset_S_Verifying --> M_HotOverrideAsset_S_Disabled: "HotOverrideAsset.Disable"
    M_HotOverrideAsset_S_CircuitBroken --> M_HotOverrideAsset_S_Active: "HotOverrideAsset.Activate"
    M_HotOverrideAsset_S_CircuitBroken --> M_HotOverrideAsset_S_Verifying: "HotOverrideAsset.EnterVerify"
    M_HotOverrideAsset_S_CircuitBroken --> M_HotOverrideAsset_S_RolledBack: "HotOverrideAsset.Rollback"
    M_HotOverrideAsset_S_CircuitBroken --> M_HotOverrideAsset_S_Disabled: "HotOverrideAsset.Disable"
    M_HotOverrideAsset_S_RolledBack --> M_HotOverrideAsset_S_Active: "HotOverrideAsset.Activate"
    M_HotOverrideAsset_S_RolledBack --> M_HotOverrideAsset_S_Verifying: "HotOverrideAsset.EnterVerify"
    M_HotOverrideAsset_S_RolledBack --> M_HotOverrideAsset_S_RolledBack: "HotOverrideAsset.Rollback"
    M_HotOverrideAsset_S_RolledBack --> M_HotOverrideAsset_S_Disabled: "HotOverrideAsset.Disable"
    M_InboxItem_S_Queued --> M_InboxItem_S_Claimed: "InboxItem.Claim"
    M_InboxItem_S_Queued --> M_InboxItem_S_Done: "InboxItem.Complete"
    M_InboxItem_S_Queued --> M_InboxItem_S_Dismissed: "InboxItem.Dismiss"
    M_InboxItem_S_Claimed --> M_InboxItem_S_Queued: "InboxItem.Release"
    M_InboxItem_S_Claimed --> M_InboxItem_S_Done: "InboxItem.Complete"
    M_InboxItem_S_Claimed --> M_InboxItem_S_Dismissed: "InboxItem.Dismiss"
    [*] --> M_ManagedExecTransition_S_Running
    M_ManagedExecTransition_S_Running --> M_ManagedExecTransition_S_Succeeded: "ManagedExecTransition.Succeeded"
    M_ManagedExecTransition_S_Running --> M_ManagedExecTransition_S_Failed: "ManagedExecTransition.Failed"
    M_ManagedExecTransition_S_Running --> M_ManagedExecTransition_S_TimedOut: "ManagedExecTransition.TimedOut"
    M_ManagedExecTransition_S_Running --> M_ManagedExecTransition_S_Cancelled: "ManagedExecTransition.Cancelled"
    M_ManagedExecTransition_S_Running --> M_ManagedExecTransition_S_InterruptedByRestart: "ManagedExecTransition.InterruptedByRestart"
    M_ManagedExecTransition_S_Cancelled --> [*]
    M_ManagedExecTransition_S_Failed --> [*]
    M_ManagedExecTransition_S_InterruptedByRestart --> [*]
    M_ManagedExecTransition_S_Succeeded --> [*]
    M_ManagedExecTransition_S_TimedOut --> [*]
    [*] --> M_MemoryReconcile_S_Running
    M_MemoryReconcile_S_Running --> M_MemoryReconcile_S_Completed: "MemoryReconcile.Complete"
    M_MemoryReconcile_S_Running --> M_MemoryReconcile_S_Failed: "MemoryReconcile.Fail"
    M_MemoryReconcile_S_Completed --> [*]
    M_MemoryReconcile_S_Failed --> [*]
    M_MemoryConflict_S_Open --> M_MemoryConflict_S_ResolvedBug: "MemoryConflict.FixCode"
    M_MemoryConflict_S_Open --> M_MemoryConflict_S_ResolvedMemory: "MemoryConflict.UpdateMemory"
    M_MemoryConflict_S_Open --> M_MemoryConflict_S_Dismissed: "MemoryConflict.Dismiss"
    M_Patrol_S_Disabled --> M_Patrol_S_Enabled: "Patrol.Enable"
    M_Patrol_S_Enabled --> M_Patrol_S_Disabled: "Patrol.Disable"
    M_Patrol_S_Enabled --> M_Patrol_S_Enabled: "Patrol.Trigger"
    M_Patrol_S_Enabled --> M_Patrol_S_Enabled: "Patrol.Silence"
    M_Patrol_S_Disabled --> M_Patrol_S_Disabled: "Patrol.Delete"
    M_Patrol_S_Enabled --> M_Patrol_S_Enabled: "Patrol.Delete"
    M_Pause_S_Active --> M_Pause_S_Paused: "Pause.Pause"
    M_Pause_S_Paused --> M_Pause_S_Active: "Pause.Resume"
    [*] --> M_PlanStep_S_Failed
    [*] --> M_PlanStep_S_Pending
    M_PlanStep_S_Pending --> M_PlanStep_S_InProgress: "PlanStep.Start"
    M_PlanStep_S_Edited --> M_PlanStep_S_InProgress: "PlanStep.Start"
    M_PlanStep_S_Pending --> M_PlanStep_S_Edited: "PlanStep.Edit"
    M_PlanStep_S_Pending --> M_PlanStep_S_Done: "PlanStep.Complete"
    M_PlanStep_S_InProgress --> M_PlanStep_S_Done: "PlanStep.Complete"
    M_PlanStep_S_Edited --> M_PlanStep_S_Done: "PlanStep.Complete"
    M_PlanStep_S_Pending --> M_PlanStep_S_Skipped: "PlanStep.Skip"
    M_PlanStep_S_InProgress --> M_PlanStep_S_Skipped: "PlanStep.Skip"
    M_PlanStep_S_Edited --> M_PlanStep_S_Skipped: "PlanStep.Skip"
    M_PlanStep_S_Pending --> M_PlanStep_S_Removed: "PlanStep.Remove"
    M_PlanStep_S_InProgress --> M_PlanStep_S_Removed: "PlanStep.Remove"
    M_PlanStep_S_Done --> M_PlanStep_S_Removed: "PlanStep.Remove"
    M_PlanStep_S_Edited --> M_PlanStep_S_Removed: "PlanStep.Remove"
    M_PlanStep_S_Failed --> M_PlanStep_S_Removed: "PlanStep.Remove"
    M_PlanStep_S_Skipped --> M_PlanStep_S_Removed: "PlanStep.Remove"
    M_PlanStep_S_Done --> [*]
    M_PlanStep_S_Removed --> [*]
    M_PlanStep_S_Skipped --> [*]
    [*] --> M_RepeatToolTransition_S_Track
    M_RepeatToolTransition_S_Exclude --> M_RepeatToolTransition_S_Exclude: "RepeatToolTransition.(false, false)"
    M_RepeatToolTransition_S_Exclude --> M_RepeatToolTransition_S_Exclude: "RepeatToolTransition.(false, true)"
    M_RepeatToolTransition_S_Exclude --> M_RepeatToolTransition_S_Exclude: "RepeatToolTransition.(true, false)"
    M_RepeatToolTransition_S_Exclude --> M_RepeatToolTransition_S_Exclude: "RepeatToolTransition.(true, true)"
    M_RepeatToolTransition_S_RestartAfterSuccess --> M_RepeatToolTransition_S_RestartAfterSuccess: "RepeatToolTransition.(true, false)"
    M_RepeatToolTransition_S_RestartAfterSuccess --> M_RepeatToolTransition_S_RestartAfterSuccess: "RepeatToolTransition.(true, true)"
    M_RepeatToolTransition_S_RestartAfterSuccess --> M_RepeatToolTransition_S_RestartAfterSuccess: "RepeatToolTransition.(false, true)"
    M_RepeatToolTransition_S_RestartAfterSuccess --> M_RepeatToolTransition_S_RestartAfterSuccess: "RepeatToolTransition.(false, false)"
    M_RepeatToolTransition_S_Track --> M_RepeatToolTransition_S_Track: "RepeatToolTransition.(false, true)"
    M_RepeatToolTransition_S_Track --> M_RepeatToolTransition_S_Track: "RepeatToolTransition.(true, true)"
    M_RepeatToolTransition_S_Track --> M_RepeatToolTransition_S_Track: "RepeatToolTransition.(false, false)"
    M_RepeatToolTransition_S_Track --> M_RepeatToolTransition_S_Track: "RepeatToolTransition.(true, false)"
    [*] --> M_Task_S_Created
    [*] --> M_Task_S_ReadyForReview
    M_Task_S_ClosedSucceeded --> M_Task_S_Archived: "Task.Archive"
    M_Task_S_ClosedSucceeded --> M_Task_S_ClosedSucceeded: "Task.Audit"
    M_Task_S_IdleYielded --> M_Task_S_Queued: "Task.Reopen"
    M_Task_S_IdleYielded --> M_Task_S_ClosedSucceeded: "Task.Close"
    M_Task_S_IdleYielded --> M_Task_S_Archived: "Task.Archive"
    M_Task_S_IdleYielded --> M_Task_S_IdleYielded: "Task.Audit"
    M_Task_S_ClosedStopped --> M_Task_S_Queued: "Task.Reopen"
    M_Task_S_ClosedStopped --> M_Task_S_Archived: "Task.Archive"
    M_Task_S_ClosedStopped --> M_Task_S_ClosedStopped: "Task.Audit"
    M_Task_S_ClosedOther --> M_Task_S_Queued: "Task.Reopen"
    M_Task_S_ClosedOther --> M_Task_S_Archived: "Task.Archive"
    M_Task_S_ClosedOther --> M_Task_S_ClosedOther: "Task.Audit"
    M_Task_S_Failed --> M_Task_S_Queued: "Task.Reopen"
    M_Task_S_Failed --> M_Task_S_ClosedSucceeded: "Task.Close"
    M_Task_S_Failed --> M_Task_S_Archived: "Task.Archive"
    M_Task_S_Failed --> M_Task_S_Failed: "Task.Audit"
    M_Task_S_Stopped --> M_Task_S_Queued: "Task.Reopen"
    M_Task_S_Stopped --> M_Task_S_Queued: "Task.Steer"
    M_Task_S_Stopped --> M_Task_S_ClosedSucceeded: "Task.Close"
    M_Task_S_Stopped --> M_Task_S_Archived: "Task.Archive"
    M_Task_S_Stopped --> M_Task_S_Stopped: "Task.Audit"
    M_Task_S_Stopped --> M_Task_S_Queued: "Task.Enqueue"
    M_Task_S_Created --> M_Task_S_ClosedStopped: "Task.Stop"
    M_Task_S_Created --> M_Task_S_Queued: "Task.Resume"
    M_Task_S_Created --> M_Task_S_Queued: "Task.Steer"
    M_Task_S_Created --> M_Task_S_ClosedSucceeded: "Task.Close"
    M_Task_S_Created --> M_Task_S_Created: "Task.InspectStall"
    M_Task_S_Created --> M_Task_S_Queued: "Task.Enqueue"
    M_Task_S_Created --> M_Task_S_Running: "Task.StartExecution"
    M_Task_S_Created --> M_Task_S_Waiting: "Task.AskUser"
    M_Task_S_Created --> M_Task_S_Blocked: "Task.AskAgent"
    M_Task_S_Created --> M_Task_S_Blocked: "Task.EscalateApproval"
    M_Task_S_Queued --> M_Task_S_ClosedStopped: "Task.Stop"
    M_Task_S_Queued --> M_Task_S_Queued: "Task.Resume"
    M_Task_S_Queued --> M_Task_S_Queued: "Task.Steer"
    M_Task_S_Queued --> M_Task_S_ClosedSucceeded: "Task.Close"
    M_Task_S_Queued --> M_Task_S_Queued: "Task.InspectStall"
    M_Task_S_Queued --> M_Task_S_Queued: "Task.Enqueue"
    M_Task_S_Queued --> M_Task_S_Running: "Task.StartExecution"
    M_Task_S_Queued --> M_Task_S_Waiting: "Task.AskUser"
    M_Task_S_Queued --> M_Task_S_Blocked: "Task.AskAgent"
    M_Task_S_Queued --> M_Task_S_Blocked: "Task.EscalateApproval"
    M_Task_S_Running --> M_Task_S_ClosedStopped: "Task.Stop"
    M_Task_S_Running --> M_Task_S_Queued: "Task.Resume"
    M_Task_S_Running --> M_Task_S_Queued: "Task.Steer"
    M_Task_S_Running --> M_Task_S_ClosedSucceeded: "Task.Close"
    M_Task_S_Running --> M_Task_S_Running: "Task.InspectStall"
    M_Task_S_Running --> M_Task_S_Queued: "Task.Enqueue"
    M_Task_S_Running --> M_Task_S_Running: "Task.StartExecution"
    M_Task_S_Running --> M_Task_S_Waiting: "Task.AskUser"
    M_Task_S_Running --> M_Task_S_Blocked: "Task.AskAgent"
    M_Task_S_Running --> M_Task_S_Blocked: "Task.EscalateApproval"
    M_Task_S_Waiting --> M_Task_S_ClosedStopped: "Task.Stop"
    M_Task_S_Waiting --> M_Task_S_Queued: "Task.Resume"
    M_Task_S_Waiting --> M_Task_S_Queued: "Task.Steer"
    M_Task_S_Waiting --> M_Task_S_ClosedSucceeded: "Task.Close"
    M_Task_S_Waiting --> M_Task_S_Queued: "Task.Enqueue"
    M_Task_S_Waiting --> M_Task_S_Waiting: "Task.AskUser"
    M_Task_S_Waiting --> M_Task_S_Blocked: "Task.AskAgent"
    M_Task_S_Waiting --> M_Task_S_Queued: "Task.ApproveApproval"
    M_Task_S_Waiting --> M_Task_S_ClosedOther: "Task.RejectApproval"
    M_Task_S_Waiting --> M_Task_S_Blocked: "Task.EscalateApproval"
    M_Task_S_Waiting --> M_Task_S_Queued: "Task.AcceptHumanReply"
    M_Task_S_Blocked --> M_Task_S_ClosedStopped: "Task.Stop"
    M_Task_S_Blocked --> M_Task_S_Queued: "Task.Resume"
    M_Task_S_Blocked --> M_Task_S_Queued: "Task.Steer"
    M_Task_S_Blocked --> M_Task_S_ClosedSucceeded: "Task.Close"
    M_Task_S_Blocked --> M_Task_S_Queued: "Task.Enqueue"
    M_Task_S_Blocked --> M_Task_S_Waiting: "Task.AskUser"
    M_Task_S_Blocked --> M_Task_S_Blocked: "Task.AskAgent"
    M_Task_S_Blocked --> M_Task_S_Queued: "Task.ApproveApproval"
    M_Task_S_Blocked --> M_Task_S_ClosedOther: "Task.RejectApproval"
    M_Task_S_Blocked --> M_Task_S_Blocked: "Task.EscalateApproval"
    M_Task_S_Blocked --> M_Task_S_Queued: "Task.AcceptHumanReply"
    M_Task_S_ReadyForReview --> M_Task_S_Queued: "Task.Resume"
    M_Task_S_ReadyForReview --> M_Task_S_ClosedSucceeded: "Task.Close"
    M_Task_S_ReadyForReview --> M_Task_S_Queued: "Task.Enqueue"
    M_Task_S_ReadyForReview --> M_Task_S_Waiting: "Task.AskUser"
    M_Task_S_ReadyForReview --> M_Task_S_Blocked: "Task.AskAgent"
    M_Task_S_ReadyForReview --> M_Task_S_Blocked: "Task.EscalateApproval"
    M_Task_S_Archived --> [*]
    M_Task_S_ClosedOther --> [*]
    M_Task_S_ClosedStopped --> [*]
    M_Task_S_ClosedSucceeded --> [*]
    M_Task_S_Failed --> [*]
    M_Task_S_IdleYielded --> [*]
    M_Task_S_Stopped --> [*]
    [*] --> M_TechMasterEvolution_S_Base
    M_TechMasterEvolution_S_Base --> M_TechMasterEvolution_S_Verifying: "TechMasterEvolution.Promote"
    M_TechMasterEvolution_S_Confirmed --> M_TechMasterEvolution_S_Verifying: "TechMasterEvolution.Promote"
    M_TechMasterEvolution_S_RolledBack --> M_TechMasterEvolution_S_Verifying: "TechMasterEvolution.Promote"
    M_TechMasterEvolution_S_Verifying --> M_TechMasterEvolution_S_Confirmed: "TechMasterEvolution.Confirm"
    M_TechMasterEvolution_S_Verifying --> M_TechMasterEvolution_S_RolledBack: "TechMasterEvolution.SelfRollback"
    M_TechMasterEvolution_S_Verifying --> M_TechMasterEvolution_S_RolledBack: "TechMasterEvolution.VerifyTimeout"
    M_TechMasterEvolution_S_Confirmed --> M_TechMasterEvolution_S_RolledBack: "TechMasterEvolution.SelfRollback"
    [*] --> M_TurnLoop_S_Preparing
    [*] --> M_TurnLoop_S_Unknown
    M_TurnLoop_S_CallingModel --> M_TurnLoop_S_ExecutingTools: "TurnLoop.ExecuteTools"
    M_TurnLoop_S_CallingModel --> M_TurnLoop_S_RecoveringEmptyResponse: "TurnLoop.Empty"
    M_TurnLoop_S_CallingModel --> M_TurnLoop_S_FailingOver: "TurnLoop.SwitchEmpty"
    M_TurnLoop_S_CallingModel --> M_TurnLoop_S_FailingOver: "TurnLoop.Failover"
    M_TurnLoop_S_CallingModel --> M_TurnLoop_S_CallingModel: "TurnLoop.Retry"
    M_TurnLoop_S_CallingModel --> M_TurnLoop_S_NudgingExitContract: "TurnLoop.Nudge"
    M_TurnLoop_S_CallingModel --> M_TurnLoop_S_Finalizing: "TurnLoop.Finish"
    M_TurnLoop_S_ExecutingTools --> M_TurnLoop_S_Finalizing: "TurnLoop.Finish"
    M_TurnLoop_S_Preparing --> M_TurnLoop_S_Failed: "TurnLoop.Fail"
    M_TurnLoop_S_CallingModel --> M_TurnLoop_S_Failed: "TurnLoop.Fail"
    M_TurnLoop_S_FailingOver --> M_TurnLoop_S_Failed: "TurnLoop.Fail"
    M_TurnLoop_S_RecoveringEmptyResponse --> M_TurnLoop_S_Failed: "TurnLoop.Fail"
    M_TurnLoop_S_NudgingExitContract --> M_TurnLoop_S_Failed: "TurnLoop.Fail"
    M_TurnLoop_S_Preparing --> M_TurnLoop_S_Aborted: "TurnLoop.Abort"
    M_TurnLoop_S_CallingModel --> M_TurnLoop_S_Aborted: "TurnLoop.Abort"
    M_TurnLoop_S_ExecutingTools --> M_TurnLoop_S_Aborted: "TurnLoop.Abort"
    M_TurnLoop_S_FailingOver --> M_TurnLoop_S_Aborted: "TurnLoop.Abort"
    M_TurnLoop_S_RecoveringEmptyResponse --> M_TurnLoop_S_Aborted: "TurnLoop.Abort"
    M_TurnLoop_S_NudgingExitContract --> M_TurnLoop_S_Aborted: "TurnLoop.Abort"
    M_TurnLoop_S_RecoveringEmptyResponse --> M_TurnLoop_S_RecoveringEmptyResponse: "TurnLoop.CompactContext"
    M_TurnLoop_S_NudgingExitContract --> M_TurnLoop_S_NudgingExitContract: "TurnLoop.CompactContext"
    M_TurnLoop_S_FailingOver --> M_TurnLoop_S_FailingOver: "TurnLoop.CompactContext"
    M_TurnLoop_S_Preparing --> M_TurnLoop_S_Preparing: "TurnLoop.CompactContext"
    M_TurnLoop_S_CallingModel --> M_TurnLoop_S_CallingModel: "TurnLoop.CompactContext"
    M_TurnLoop_S_Preparing --> M_TurnLoop_S_CallingModel: "TurnLoop.CallModel"
    M_TurnLoop_S_CallingModel --> M_TurnLoop_S_CallingModel: "TurnLoop.CallModel"
    M_TurnLoop_S_RecoveringEmptyResponse --> M_TurnLoop_S_CallingModel: "TurnLoop.CallModel"
    M_TurnLoop_S_NudgingExitContract --> M_TurnLoop_S_CallingModel: "TurnLoop.CallModel"
    M_TurnLoop_S_FailingOver --> M_TurnLoop_S_CallingModel: "TurnLoop.CallModel"
    M_TurnLoop_S_CallingModel --> M_TurnLoop_S_Preparing: "TurnLoop.RotateCheckpoint"
    M_TurnLoop_S_ExecutingTools --> M_TurnLoop_S_Preparing: "TurnLoop.ExecuteTools"
    M_TurnLoop_S_Finalizing --> M_TurnLoop_S_Done: "TurnLoop.Finalize"
    M_TurnLoop_S_Done --> M_TurnLoop_S_Done: "TurnLoop.Finalize"
    M_TurnLoop_S_Failed --> M_TurnLoop_S_Failed: "TurnLoop.Finalize"
    M_TurnLoop_S_Aborted --> M_TurnLoop_S_Aborted: "TurnLoop.Finalize"
    M_TurnLoop_S_Unknown --> M_TurnLoop_S_Failed: "TurnLoop.Finalize"
    M_TurnLoop_S_Aborted --> [*]
    M_TurnLoop_S_Done --> [*]
    M_TurnLoop_S_Failed --> [*]
    [*] --> M_UpgradeInbox_S_PendingApproval
    M_UpgradeInbox_S_PendingApproval --> M_UpgradeInbox_S_PendingApproval: "UpgradeInbox.AttachTriage"
    M_UpgradeInbox_S_PendingApproval --> M_UpgradeInbox_S_Approved: "UpgradeInbox.Approve"
    M_UpgradeInbox_S_PendingApproval --> M_UpgradeInbox_S_Rejected: "UpgradeInbox.Reject"
    M_UpgradeInbox_S_Approved --> M_UpgradeInbox_S_InProgress: "UpgradeInbox.StartWork"
    M_UpgradeInbox_S_Approved --> M_UpgradeInbox_S_Completed: "UpgradeInbox.Complete"
    M_UpgradeInbox_S_InProgress --> M_UpgradeInbox_S_RehearsalPassed: "UpgradeInbox.MarkRehearsalPassed"
    M_UpgradeInbox_S_InProgress --> M_UpgradeInbox_S_Completed: "UpgradeInbox.Complete"
    M_UpgradeInbox_S_InProgress --> M_UpgradeInbox_S_PendingApproval: "UpgradeInbox.Reject"
    M_UpgradeInbox_S_RehearsalPassed --> M_UpgradeInbox_S_Completed: "UpgradeInbox.Complete"
    [*] --> M_CheckpointCursor_S_Active
    [*] --> M_CheckpointCursor_S_Unknown
    M_CheckpointCursor_S_Active --> M_CheckpointCursor_S_Active: "CheckpointCursor.InspectTree"
    M_CheckpointCursor_S_Active --> M_CheckpointCursor_S_Active: "CheckpointCursor.Save"
    M_CheckpointCursor_S_Active --> M_CheckpointCursor_S_LoadAdmit: "CheckpointCursor.AdmitLoad"
    M_CheckpointCursor_S_LoadAdmit --> M_CheckpointCursor_S_Active: "CheckpointCursor.Deny"
    M_CheckpointCursor_S_LoadAdmit --> M_CheckpointCursor_S_ReclaimingChildren: "CheckpointCursor.ReclaimChildren"
    M_CheckpointCursor_S_LoadAdmit --> M_CheckpointCursor_S_Reloading: "CheckpointCursor.CommitBranch"
    M_CheckpointCursor_S_ReclaimingChildren --> M_CheckpointCursor_S_Active: "CheckpointCursor.Deny"
    M_CheckpointCursor_S_ReclaimingChildren --> M_CheckpointCursor_S_Reloading: "CheckpointCursor.CommitBranch"
    M_CheckpointCursor_S_Reloading --> M_CheckpointCursor_S_Active: "CheckpointCursor.CommitBranch"
    [*] --> M_SseStream_S_Reading
    M_SseStream_S_Reading --> M_SseStream_S_Reading: "SseStream.Data"
    M_SseStream_S_Reading --> M_SseStream_S_TerminalReceived: "SseStream.Complete"
    M_SseStream_S_TerminalReceived --> M_SseStream_S_Done: "SseStream.Eof"
    [*] --> M_ResponsesCall_S_Unknown
    M_ResponsesCall_S_Unknown --> M_ResponsesCall_S_Pending: "ResponsesCall.Start"
    M_ResponsesCall_S_Unknown --> M_ResponsesCall_S_Finished: "ResponsesCall.Finish"
    M_ResponsesCall_S_Pending --> M_ResponsesCall_S_Pending: "ResponsesCall.Delta"
    M_ResponsesCall_S_Pending --> M_ResponsesCall_S_Finished: "ResponsesCall.Finish"
    M_ResponsesCall_S_Finished --> M_ResponsesCall_S_Finished: "ResponsesCall.Finish"
    [*] --> M_V2MessageTransition_S_Idle
    M_V2MessageTransition_S_Idle --> M_V2MessageTransition_S_Selected: "V2MessageTransition.SelectToggle, false)"
    M_V2MessageTransition_S_Idle --> M_V2MessageTransition_S_Selected: "V2MessageTransition.SelectToggle, true)"
    M_V2MessageTransition_S_Selected --> M_V2MessageTransition_S_Idle: "V2MessageTransition.SelectToggle, true)"
    M_V2MessageTransition_S_Selected --> M_V2MessageTransition_S_Selected: "V2MessageTransition.SelectToggle, false)"
    M_V2MessageTransition_S_Editing --> M_V2MessageTransition_S_Editing: "V2MessageTransition.SelectToggle, true)"
    M_V2MessageTransition_S_Editing --> M_V2MessageTransition_S_Selected: "V2MessageTransition.SelectToggle, false)"
    M_V2MessageTransition_S_Idle --> M_V2MessageTransition_S_Editing: "V2MessageTransition.EnterEdit, false)"
    M_V2MessageTransition_S_Idle --> M_V2MessageTransition_S_Editing: "V2MessageTransition.EnterEdit, true)"
    M_V2MessageTransition_S_Selected --> M_V2MessageTransition_S_Editing: "V2MessageTransition.EnterEdit, false)"
    M_V2MessageTransition_S_Selected --> M_V2MessageTransition_S_Editing: "V2MessageTransition.EnterEdit, true)"
    M_V2MessageTransition_S_Editing --> M_V2MessageTransition_S_Editing: "V2MessageTransition.EnterEdit, false)"
    M_V2MessageTransition_S_Editing --> M_V2MessageTransition_S_Editing: "V2MessageTransition.EnterEdit, true)"
    M_V2MessageTransition_S_Idle --> M_V2MessageTransition_S_Idle: "V2MessageTransition.CancelEdit, false)"
    M_V2MessageTransition_S_Idle --> M_V2MessageTransition_S_Idle: "V2MessageTransition.CancelEdit, true)"
    M_V2MessageTransition_S_Selected --> M_V2MessageTransition_S_Idle: "V2MessageTransition.CancelEdit, false)"
    M_V2MessageTransition_S_Selected --> M_V2MessageTransition_S_Idle: "V2MessageTransition.CancelEdit, true)"
    M_V2MessageTransition_S_Editing --> M_V2MessageTransition_S_Idle: "V2MessageTransition.CancelEdit, false)"
    M_V2MessageTransition_S_Editing --> M_V2MessageTransition_S_Idle: "V2MessageTransition.CancelEdit, true)"
    M_V2MessageTransition_S_Idle --> M_V2MessageTransition_S_Idle: "V2MessageTransition.SubmitEdit, false)"
    M_V2MessageTransition_S_Idle --> M_V2MessageTransition_S_Idle: "V2MessageTransition.SubmitEdit, true)"
    M_V2MessageTransition_S_Selected --> M_V2MessageTransition_S_Idle: "V2MessageTransition.SubmitEdit, false)"
    M_V2MessageTransition_S_Selected --> M_V2MessageTransition_S_Idle: "V2MessageTransition.SubmitEdit, true)"
    M_V2MessageTransition_S_Editing --> M_V2MessageTransition_S_Idle: "V2MessageTransition.SubmitEdit, false)"
    M_V2MessageTransition_S_Editing --> M_V2MessageTransition_S_Idle: "V2MessageTransition.SubmitEdit, true)"
    M_V2MessageTransition_S_Selected --> M_V2MessageTransition_S_Selected: "V2MessageTransition.ToggleMore, true)"
    M_V2MessageTransition_S_Selected --> M_V2MessageTransition_S_Selected: "V2MessageTransition.ToggleMore, false)"
    M_V2MessageTransition_S_Idle --> M_V2MessageTransition_S_Selected: "V2MessageTransition.ToggleMore, false)"
    M_V2MessageTransition_S_Idle --> M_V2MessageTransition_S_Selected: "V2MessageTransition.ToggleMore, true)"
    M_V2MessageTransition_S_Editing --> M_V2MessageTransition_S_Selected: "V2MessageTransition.ToggleMore, false)"
    M_V2MessageTransition_S_Editing --> M_V2MessageTransition_S_Selected: "V2MessageTransition.ToggleMore, true)"
    M_V2MessageTransition_S_Idle --> M_V2MessageTransition_S_Idle: "V2MessageTransition.Clear, false)"
    M_V2MessageTransition_S_Idle --> M_V2MessageTransition_S_Idle: "V2MessageTransition.Clear, true)"
    M_V2MessageTransition_S_Selected --> M_V2MessageTransition_S_Idle: "V2MessageTransition.Clear, false)"
    M_V2MessageTransition_S_Selected --> M_V2MessageTransition_S_Idle: "V2MessageTransition.Clear, true)"
    M_V2MessageTransition_S_Editing --> M_V2MessageTransition_S_Idle: "V2MessageTransition.Clear, false)"
    M_V2MessageTransition_S_Editing --> M_V2MessageTransition_S_Idle: "V2MessageTransition.Clear, true)"
```

## Execution Netlist Graph

```mermaid
flowchart LR
    EMPTY["No matching circuits found"]
```

## Global Business Flow Graph

```mermaid
flowchart TD
    OBJ_Bug[("Bug")]
    OBJ_Ticket[("Ticket")]
    OBJ_Task[("Task")]
    OBJ_Turn[("Turn")]
    OBJ_ReviewReceipt[("ReviewReceipt")]
    OBJ_Approval[("Approval")]
    OBJ_InboxItem[("InboxItem")]
    OBJ_DesignSession[("DesignSession")]
    OBJ_MemoryEntry[("MemoryEntry")]
    OBJ_PatrolEvent[("PatrolEvent")]
    OBJ_PatrolJob[("PatrolJob")]
    OBJ_PendingTimer[("PendingTimer")]
    OBJ_ManagedExecJob[("ManagedExecJob")]
    OBJ_WatchdogWokenState[("WatchdogWokenState")]
    OBJ_AutoDispatchState[("AutoDispatchState")]
    OBJ_ClusterNodeState[("ClusterNodeState")]
    OBJ_PauseAndGateState[("PauseAndGateState")]
    OBJ_QueuedPrompt[("QueuedPrompt")]
    OBJ_RuntimeGovernanceState[("RuntimeGovernanceState")]
    OBJ_PowerAndMetricsState[("PowerAndMetricsState")]
    OBJ_MachineVault[("MachineVault")]
    OBJ_Gateway[("Gateway")]
    OBJ_BrowserArbitrator[("BrowserArbitrator")]
    OBJ_Workspace[("Workspace")]
    OBJ_MemoryReconcileLedger[("MemoryReconcileLedger")]
    OBJ_DaemonReleaseManifest[("DaemonReleaseManifest")]
    OBJ_KernelTomlConfig[("KernelTomlConfig")]
    OBJ_CodeIntelAndErrorSamples[("CodeIntelAndErrorSamples")]
    OBJ_AgentAllowedPathsAndNicknames[("AgentAllowedPathsAndNicknames")]
    OBJ_TechMasterEvolution[("TechMasterEvolution")]
    OBJ_HotOverrideAsset[("HotOverrideAsset")]
    OBJ_DynamicPlugin[("DynamicPlugin")]
    OBJ_UpgradeInbox[("UpgradeInbox")]
    OBJ_ConnectionRouteState[("ConnectionRouteState")]
    OBJ_Workspace -->|"scopes"| OBJ_Bug
    OBJ_Workspace -->|"scopes"| OBJ_Ticket
    OBJ_AutoDispatchState -->|"throttles"| OBJ_Bug
    OBJ_Bug -->|"dispatches"| OBJ_Ticket
    OBJ_Ticket -->|"binds"| OBJ_Task
    OBJ_Task -->|"tracks"| OBJ_Bug
    OBJ_Task -->|"evidences"| OBJ_ReviewReceipt
    OBJ_Task -->|"spawns"| OBJ_Task
    OBJ_Task -->|"executes"| OBJ_Turn
    OBJ_Task -->|"requests"| OBJ_Approval
    OBJ_PendingTimer -->|"wakes"| OBJ_Task
    OBJ_ManagedExecJob -->|"wakes"| OBJ_Task
    OBJ_WatchdogWokenState -->|"dedupes"| OBJ_Task
    OBJ_PauseAndGateState -->|"gates"| OBJ_Task
    OBJ_QueuedPrompt -->|"flushes_to"| OBJ_Task
    OBJ_PatrolJob -->|"produces"| OBJ_PatrolEvent
    OBJ_PatrolEvent -->|"enqueues"| OBJ_InboxItem
    OBJ_InboxItem -->|"wakes"| OBJ_Task
    OBJ_DesignSession -->|"produces"| OBJ_Bug
    OBJ_MemoryEntry -->|"reconciles"| OBJ_Bug
    OBJ_ClusterNodeState -->|"routes"| OBJ_Ticket
```

## Global Permission & Trust Boundary Graph

```mermaid
flowchart LR
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_law_implicit_no_self_close(["law_implicit_no_self_close"])
    PERM_law_implicit_no_self_close_implicit__agent{"law_implicit_no_self_close:implicit->agent"}
    TGT_agent[("agent")]
    ACT_law_implicit_no_self_close -->|"implicit"| PERM_law_implicit_no_self_close_implicit__agent
    PERM_law_implicit_no_self_close_implicit__agent -->|"task.close"| TGT_agent
    ACT_law_implicit_no_ask_user(["law_implicit_no_ask_user"])
    PERM_law_implicit_no_ask_user_implicit__agent{"law_implicit_no_ask_user:implicit->agent"}
    TGT_agent[("agent")]
    ACT_law_implicit_no_ask_user -->|"implicit"| PERM_law_implicit_no_ask_user_implicit__agent
    PERM_law_implicit_no_ask_user_implicit__agent -->|"ask.user"| TGT_agent
    ACT_law_auditor_no_ask_agent(["law_auditor_no_ask_agent"])
    PERM_law_auditor_no_ask_agent_auditor__agent{"law_auditor_no_ask_agent:auditor->agent"}
    TGT_agent[("agent")]
    ACT_law_auditor_no_ask_agent -->|"auditor"| PERM_law_auditor_no_ask_agent_auditor__agent
    PERM_law_auditor_no_ask_agent_auditor__agent -->|"ask.agent"| TGT_agent
    ACT_law_memory_no_fs_write(["law_memory_no_fs_write"])
    PERM_law_memory_no_fs_write_memory__agent{"law_memory_no_fs_write:memory->agent"}
    TGT_agent[("agent")]
    ACT_law_memory_no_fs_write -->|"memory"| PERM_law_memory_no_fs_write_memory__agent
    PERM_law_memory_no_fs_write_memory__agent -->|"filesystem.write"| TGT_agent
    ACT_law_acp_explicit_target_only(["law_acp_explicit_target_only"])
    PERM_law_acp_explicit_target_only_external_acp__acp{"law_acp_explicit_target_only:external_acp->acp"}
    TGT_acp[("acp")]
    ACT_law_acp_explicit_target_only -->|"external_acp"| PERM_law_acp_explicit_target_only_external_acp__acp
    PERM_law_acp_explicit_target_only_external_acp__acp -->|"task.create"| TGT_acp
    ACT_human(["human"])
    PERM_human_http_api__agent__{"human:http_api->agent.*"}
    TGT_agent__[("agent.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__agent__
    PERM_human_http_api__agent__ -->|"allow"| TGT_agent__
    ACT_human(["human"])
    PERM_human_http_api__approval_inbox__{"human:http_api->approval_inbox.*"}
    TGT_approval_inbox__[("approval_inbox.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__approval_inbox__
    PERM_human_http_api__approval_inbox__ -->|"allow"| TGT_approval_inbox__
    ACT_human(["human"])
    PERM_human_http_api__bug__{"human:http_api->bug.*"}
    TGT_bug__[("bug.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__bug__
    PERM_human_http_api__bug__ -->|"allow"| TGT_bug__
    ACT_human(["human"])
    PERM_human_http_api__chat_queue__{"human:http_api->chat_queue.*"}
    TGT_chat_queue__[("chat_queue.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__chat_queue__
    PERM_human_http_api__chat_queue__ -->|"allow"| TGT_chat_queue__
    ACT_human(["human"])
    PERM_human_http_api__cluster__{"human:http_api->cluster.*"}
    TGT_cluster__[("cluster.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__cluster__
    PERM_human_http_api__cluster__ -->|"allow"| TGT_cluster__
    ACT_human(["human"])
    PERM_human_http_api__connection_route__{"human:http_api->connection_route.*"}
    TGT_connection_route__[("connection_route.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__connection_route__
    PERM_human_http_api__connection_route__ -->|"allow"| TGT_connection_route__
    ACT_human(["human"])
    PERM_human_http_api__config__{"human:http_api->config.*"}
    TGT_config__[("config.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__config__
    PERM_human_http_api__config__ -->|"allow"| TGT_config__
    ACT_human(["human"])
    PERM_human_http_api__daemon__{"human:http_api->daemon.*"}
    TGT_daemon__[("daemon.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__daemon__
    PERM_human_http_api__daemon__ -->|"allow"| TGT_daemon__
    ACT_human(["human"])
    PERM_human_http_api__design__{"human:http_api->design.*"}
    TGT_design__[("design.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__design__
    PERM_human_http_api__design__ -->|"allow"| TGT_design__
    ACT_human(["human"])
    PERM_human_http_api__fs__{"human:http_api->fs.*"}
    TGT_fs__[("fs.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__fs__
    PERM_human_http_api__fs__ -->|"allow"| TGT_fs__
    ACT_human(["human"])
    PERM_human_http_api__hot_override__{"human:http_api->hot_override.*"}
    TGT_hot_override__[("hot_override.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__hot_override__
    PERM_human_http_api__hot_override__ -->|"allow"| TGT_hot_override__
    ACT_human(["human"])
    PERM_human_http_api__memory__{"human:http_api->memory.*"}
    TGT_memory__[("memory.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__memory__
    PERM_human_http_api__memory__ -->|"allow"| TGT_memory__
    ACT_human(["human"])
    PERM_human_http_api__memory_conflict__{"human:http_api->memory_conflict.*"}
    TGT_memory_conflict__[("memory_conflict.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__memory_conflict__
    PERM_human_http_api__memory_conflict__ -->|"allow"| TGT_memory_conflict__
    ACT_human(["human"])
    PERM_human_http_api__node__{"human:http_api->node.*"}
    TGT_node__[("node.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__node__
    PERM_human_http_api__node__ -->|"allow"| TGT_node__
    ACT_human(["human"])
    PERM_human_http_api__patrol__{"human:http_api->patrol.*"}
    TGT_patrol__[("patrol.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__patrol__
    PERM_human_http_api__patrol__ -->|"allow"| TGT_patrol__
    ACT_human(["human"])
    PERM_human_http_api__plugin__{"human:http_api->plugin.*"}
    TGT_plugin__[("plugin.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__plugin__
    PERM_human_http_api__plugin__ -->|"allow"| TGT_plugin__
    ACT_human(["human"])
    PERM_human_http_api__upgrade__{"human:http_api->upgrade.*"}
    TGT_upgrade__[("upgrade.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__upgrade__
    PERM_human_http_api__upgrade__ -->|"allow"| TGT_upgrade__
    ACT_human(["human"])
    PERM_human_http_api__mcp__{"human:http_api->mcp.*"}
    TGT_mcp__[("mcp.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__mcp__
    PERM_human_http_api__mcp__ -->|"allow"| TGT_mcp__
    ACT_human(["human"])
    PERM_human_http_api__project__{"human:http_api->project.*"}
    TGT_project__[("project.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__project__
    PERM_human_http_api__project__ -->|"allow"| TGT_project__
    ACT_human(["human"])
    PERM_human_http_api__provider__{"human:http_api->provider.*"}
    TGT_provider__[("provider.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__provider__
    PERM_human_http_api__provider__ -->|"allow"| TGT_provider__
    ACT_human(["human"])
    PERM_human_http_api__qqbot__{"human:http_api->qqbot.*"}
    TGT_qqbot__[("qqbot.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__qqbot__
    PERM_human_http_api__qqbot__ -->|"allow"| TGT_qqbot__
    ACT_human(["human"])
    PERM_human_http_api__runtime__{"human:http_api->runtime.*"}
    TGT_runtime__[("runtime.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__runtime__
    PERM_human_http_api__runtime__ -->|"allow"| TGT_runtime__
    ACT_human(["human"])
    PERM_human_http_api__stats__{"human:http_api->stats.*"}
    TGT_stats__[("stats.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__stats__
    PERM_human_http_api__stats__ -->|"allow"| TGT_stats__
    ACT_human(["human"])
    PERM_human_http_api__storage__{"human:http_api->storage.*"}
    TGT_storage__[("storage.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__storage__
    PERM_human_http_api__storage__ -->|"allow"| TGT_storage__
    ACT_human(["human"])
    PERM_human_http_api__system__{"human:http_api->system.*"}
    TGT_system__[("system.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__system__
    PERM_human_http_api__system__ -->|"allow"| TGT_system__
    ACT_human(["human"])
    PERM_human_http_api__task__{"human:http_api->task.*"}
    TGT_task__[("task.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__task__
    PERM_human_http_api__task__ -->|"allow"| TGT_task__
    ACT_human(["human"])
    PERM_human_http_api__ticket__{"human:http_api->ticket.*"}
    TGT_ticket__[("ticket.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__ticket__
    PERM_human_http_api__ticket__ -->|"allow"| TGT_ticket__
    ACT_human(["human"])
    PERM_human_http_api__vault__{"human:http_api->vault.*"}
    TGT_vault__[("vault.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__vault__
    PERM_human_http_api__vault__ -->|"allow"| TGT_vault__
    ACT_human(["human"])
    PERM_human_http_api__workspace__{"human:http_api->workspace.*"}
    TGT_workspace__[("workspace.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__workspace__
    PERM_human_http_api__workspace__ -->|"allow"| TGT_workspace__
    ACT_human(["human"])
    PERM_human_http_api__zterm__{"human:http_api->zterm.*"}
    TGT_zterm__[("zterm.*")]
    ACT_human -->|"http_api"| PERM_human_http_api__zterm__
    PERM_human_http_api__zterm__ -->|"allow"| TGT_zterm__
    ACT_human(["human"])
    PERM_human_http_query__agent__{"human:http_query->agent.*"}
    TGT_agent__[("agent.*")]
    ACT_human -->|"http_query"| PERM_human_http_query__agent__
    PERM_human_http_query__agent__ -->|"allow"| TGT_agent__
    ACT_human(["human"])
    PERM_human_http_query__bedrock__{"human:http_query->bedrock.*"}
    TGT_bedrock__[("bedrock.*")]
    ACT_human -->|"http_query"| PERM_human_http_query__bedrock__
    PERM_human_http_query__bedrock__ -->|"allow"| TGT_bedrock__
    ACT_human(["human"])
    PERM_human_http_query__chat__{"human:http_query->chat.*"}
    TGT_chat__[("chat.*")]
    ACT_human -->|"http_query"| PERM_human_http_query__chat__
    PERM_human_http_query__chat__ -->|"allow"| TGT_chat__
    ACT_human(["human"])
    PERM_human_http_query__checkpoint__{"human:http_query->checkpoint.*"}
    TGT_checkpoint__[("checkpoint.*")]
    ACT_human -->|"http_query"| PERM_human_http_query__checkpoint__
    PERM_human_http_query__checkpoint__ -->|"allow"| TGT_checkpoint__
    ACT_human(["human"])
    PERM_human_http_query__cluster__{"human:http_query->cluster.*"}
    TGT_cluster__[("cluster.*")]
    ACT_human -->|"http_query"| PERM_human_http_query__cluster__
    PERM_human_http_query__cluster__ -->|"allow"| TGT_cluster__
    ACT_human(["human"])
    PERM_human_http_query__connection_route__{"human:http_query->connection_route.*"}
    TGT_connection_route__[("connection_route.*")]
    ACT_human -->|"http_query"| PERM_human_http_query__connection_route__
    PERM_human_http_query__connection_route__ -->|"allow"| TGT_connection_route__
    ACT_human(["human"])
    PERM_human_http_query__daemon__{"human:http_query->daemon.*"}
    TGT_daemon__[("daemon.*")]
    ACT_human -->|"http_query"| PERM_human_http_query__daemon__
    PERM_human_http_query__daemon__ -->|"allow"| TGT_daemon__
    ACT_human(["human"])
    PERM_human_http_query__design__{"human:http_query->design.*"}
    TGT_design__[("design.*")]
    ACT_human -->|"http_query"| PERM_human_http_query__design__
    PERM_human_http_query__design__ -->|"allow"| TGT_design__
    ACT_human(["human"])
    PERM_human_http_query__fs__{"human:http_query->fs.*"}
    TGT_fs__[("fs.*")]
    ACT_human -->|"http_query"| PERM_human_http_query__fs__
    PERM_human_http_query__fs__ -->|"allow"| TGT_fs__
    ACT_human(["human"])
    PERM_human_http_query__memory__{"human:http_query->memory.*"}
    TGT_memory__[("memory.*")]
    ACT_human -->|"http_query"| PERM_human_http_query__memory__
    PERM_human_http_query__memory__ -->|"allow"| TGT_memory__
    ACT_human(["human"])
    PERM_human_http_query__patrol__{"human:http_query->patrol.*"}
    TGT_patrol__[("patrol.*")]
    ACT_human -->|"http_query"| PERM_human_http_query__patrol__
    PERM_human_http_query__patrol__ -->|"allow"| TGT_patrol__
    ACT_human(["human"])
    PERM_human_http_query__plugin__{"human:http_query->plugin.*"}
    TGT_plugin__[("plugin.*")]
    ACT_human -->|"http_query"| PERM_human_http_query__plugin__
    PERM_human_http_query__plugin__ -->|"allow"| TGT_plugin__
    ACT_human(["human"])
    PERM_human_http_query__upgrade__{"human:http_query->upgrade.*"}
    TGT_upgrade__[("upgrade.*")]
    ACT_human -->|"http_query"| PERM_human_http_query__upgrade__
    PERM_human_http_query__upgrade__ -->|"allow"| TGT_upgrade__
    ACT_human(["human"])
    PERM_human_http_query__project__{"human:http_query->project.*"}
    TGT_project__[("project.*")]
    ACT_human -->|"http_query"| PERM_human_http_query__project__
    PERM_human_http_query__project__ -->|"allow"| TGT_project__
    ACT_human(["human"])
    PERM_human_http_query__provider__{"human:http_query->provider.*"}
    TGT_provider__[("provider.*")]
    ACT_human -->|"http_query"| PERM_human_http_query__provider__
    PERM_human_http_query__provider__ -->|"allow"| TGT_provider__
    ACT_human(["human"])
    PERM_human_http_query__qqbot__{"human:http_query->qqbot.*"}
    TGT_qqbot__[("qqbot.*")]
    ACT_human -->|"http_query"| PERM_human_http_query__qqbot__
    PERM_human_http_query__qqbot__ -->|"allow"| TGT_qqbot__
    ACT_human(["human"])
    PERM_human_http_query__runtime__{"human:http_query->runtime.*"}
    TGT_runtime__[("runtime.*")]
    ACT_human -->|"http_query"| PERM_human_http_query__runtime__
    PERM_human_http_query__runtime__ -->|"allow"| TGT_runtime__
    ACT_human(["human"])
    PERM_human_http_query__storage__{"human:http_query->storage.*"}
    TGT_storage__[("storage.*")]
    ACT_human -->|"http_query"| PERM_human_http_query__storage__
    PERM_human_http_query__storage__ -->|"allow"| TGT_storage__
    ACT_human(["human"])
    PERM_human_http_query__task__{"human:http_query->task.*"}
    TGT_task__[("task.*")]
    ACT_human -->|"http_query"| PERM_human_http_query__task__
    PERM_human_http_query__task__ -->|"allow"| TGT_task__
    ACT_human(["human"])
    PERM_human_http_query__tech_master_evolution__{"human:http_query->tech_master_evolution.*"}
    TGT_tech_master_evolution__[("tech_master_evolution.*")]
    ACT_human -->|"http_query"| PERM_human_http_query__tech_master_evolution__
    PERM_human_http_query__tech_master_evolution__ -->|"allow"| TGT_tech_master_evolution__
    ACT_human(["human"])
    PERM_human_http_query__hot_override__{"human:http_query->hot_override.*"}
    TGT_hot_override__[("hot_override.*")]
    ACT_human -->|"http_query"| PERM_human_http_query__hot_override__
    PERM_human_http_query__hot_override__ -->|"allow"| TGT_hot_override__
    ACT_human(["human"])
    PERM_human_http_query__vault__{"human:http_query->vault.*"}
    TGT_vault__[("vault.*")]
    ACT_human -->|"http_query"| PERM_human_http_query__vault__
    PERM_human_http_query__vault__ -->|"allow"| TGT_vault__
    ACT_human(["human"])
    PERM_human_http_query__zterm__{"human:http_query->zterm.*"}
    TGT_zterm__[("zterm.*")]
    ACT_human -->|"http_query"| PERM_human_http_query__zterm__
    PERM_human_http_query__zterm__ -->|"allow"| TGT_zterm__
    ACT_any(["any"])
    PERM_any_kernel_tool__android__{"any:kernel_tool->android.*"}
    TGT_android__[("android.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__android__
    PERM_any_kernel_tool__android__ -->|"allow"| TGT_android__
    ACT_any(["any"])
    PERM_any_kernel_tool__approval__{"any:kernel_tool->approval.*"}
    TGT_approval__[("approval.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__approval__
    PERM_any_kernel_tool__approval__ -->|"allow"| TGT_approval__
    ACT_any(["any"])
    PERM_any_kernel_tool__ask__{"any:kernel_tool->ask.*"}
    TGT_ask__[("ask.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__ask__
    PERM_any_kernel_tool__ask__ -->|"allow"| TGT_ask__
    ACT_any(["any"])
    PERM_any_kernel_tool__board__{"any:kernel_tool->board.*"}
    TGT_board__[("board.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__board__
    PERM_any_kernel_tool__board__ -->|"allow"| TGT_board__
    ACT_any(["any"])
    PERM_any_kernel_tool__browser__{"any:kernel_tool->browser.*"}
    TGT_browser__[("browser.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__browser__
    PERM_any_kernel_tool__browser__ -->|"allow"| TGT_browser__
    ACT_any(["any"])
    PERM_any_kernel_tool__bug__{"any:kernel_tool->bug.*"}
    TGT_bug__[("bug.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__bug__
    PERM_any_kernel_tool__bug__ -->|"allow"| TGT_bug__
    ACT_any(["any"])
    PERM_any_kernel_tool__charter__{"any:kernel_tool->charter.*"}
    TGT_charter__[("charter.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__charter__
    PERM_any_kernel_tool__charter__ -->|"allow"| TGT_charter__
    ACT_any(["any"])
    PERM_any_kernel_tool__checkpoint__{"any:kernel_tool->checkpoint.*"}
    TGT_checkpoint__[("checkpoint.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__checkpoint__
    PERM_any_kernel_tool__checkpoint__ -->|"allow"| TGT_checkpoint__
    ACT_any(["any"])
    PERM_any_kernel_tool__code__{"any:kernel_tool->code.*"}
    TGT_code__[("code.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__code__
    PERM_any_kernel_tool__code__ -->|"allow"| TGT_code__
    ACT_any(["any"])
    PERM_any_kernel_tool__cua__{"any:kernel_tool->cua.*"}
    TGT_cua__[("cua.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__cua__
    PERM_any_kernel_tool__cua__ -->|"allow"| TGT_cua__
    ACT_any(["any"])
    PERM_any_kernel_tool__comm__{"any:kernel_tool->comm.*"}
    TGT_comm__[("comm.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__comm__
    PERM_any_kernel_tool__comm__ -->|"allow"| TGT_comm__
    ACT_any(["any"])
    PERM_any_kernel_tool__edge__{"any:kernel_tool->edge.*"}
    TGT_edge__[("edge.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__edge__
    PERM_any_kernel_tool__edge__ -->|"allow"| TGT_edge__
    ACT_any(["any"])
    PERM_any_kernel_tool__escalate__{"any:kernel_tool->escalate.*"}
    TGT_escalate__[("escalate.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__escalate__
    PERM_any_kernel_tool__escalate__ -->|"allow"| TGT_escalate__
    ACT_any(["any"])
    PERM_any_kernel_tool__exec__{"any:kernel_tool->exec.*"}
    TGT_exec__[("exec.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__exec__
    PERM_any_kernel_tool__exec__ -->|"allow"| TGT_exec__
    ACT_any(["any"])
    PERM_any_kernel_tool__file__{"any:kernel_tool->file.*"}
    TGT_file__[("file.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__file__
    PERM_any_kernel_tool__file__ -->|"allow"| TGT_file__
    ACT_any(["any"])
    PERM_any_kernel_tool__fs__{"any:kernel_tool->fs.*"}
    TGT_fs__[("fs.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__fs__
    PERM_any_kernel_tool__fs__ -->|"allow"| TGT_fs__
    ACT_any(["any"])
    PERM_any_kernel_tool__image__{"any:kernel_tool->image.*"}
    TGT_image__[("image.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__image__
    PERM_any_kernel_tool__image__ -->|"allow"| TGT_image__
    ACT_any(["any"])
    PERM_any_kernel_tool__inbox__{"any:kernel_tool->inbox.*"}
    TGT_inbox__[("inbox.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__inbox__
    PERM_any_kernel_tool__inbox__ -->|"allow"| TGT_inbox__
    ACT_any(["any"])
    PERM_any_kernel_tool__ledger__{"any:kernel_tool->ledger.*"}
    TGT_ledger__[("ledger.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__ledger__
    PERM_any_kernel_tool__ledger__ -->|"allow"| TGT_ledger__
    ACT_any(["any"])
    PERM_any_kernel_tool__mcp__{"any:kernel_tool->mcp.*"}
    TGT_mcp__[("mcp.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__mcp__
    PERM_any_kernel_tool__mcp__ -->|"allow"| TGT_mcp__
    ACT_any(["any"])
    PERM_any_kernel_tool__memory__{"any:kernel_tool->memory.*"}
    TGT_memory__[("memory.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__memory__
    PERM_any_kernel_tool__memory__ -->|"allow"| TGT_memory__
    ACT_any(["any"])
    PERM_any_kernel_tool__node__{"any:kernel_tool->node.*"}
    TGT_node__[("node.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__node__
    PERM_any_kernel_tool__node__ -->|"allow"| TGT_node__
    ACT_any(["any"])
    PERM_any_kernel_tool__patrol__{"any:kernel_tool->patrol.*"}
    TGT_patrol__[("patrol.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__patrol__
    PERM_any_kernel_tool__patrol__ -->|"allow"| TGT_patrol__
    ACT_any(["any"])
    PERM_any_kernel_tool__permission__{"any:kernel_tool->permission.*"}
    TGT_permission__[("permission.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__permission__
    PERM_any_kernel_tool__permission__ -->|"allow"| TGT_permission__
    ACT_any(["any"])
    PERM_any_kernel_tool__plan__{"any:kernel_tool->plan.*"}
    TGT_plan__[("plan.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__plan__
    PERM_any_kernel_tool__plan__ -->|"allow"| TGT_plan__
    ACT_any(["any"])
    PERM_any_kernel_tool__plugin__{"any:kernel_tool->plugin.*"}
    TGT_plugin__[("plugin.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__plugin__
    PERM_any_kernel_tool__plugin__ -->|"allow"| TGT_plugin__
    ACT_any(["any"])
    PERM_any_kernel_tool__upgrade__{"any:kernel_tool->upgrade.*"}
    TGT_upgrade__[("upgrade.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__upgrade__
    PERM_any_kernel_tool__upgrade__ -->|"allow"| TGT_upgrade__
    ACT_any(["any"])
    PERM_any_kernel_tool__policy__{"any:kernel_tool->policy.*"}
    TGT_policy__[("policy.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__policy__
    PERM_any_kernel_tool__policy__ -->|"allow"| TGT_policy__
    ACT_any(["any"])
    PERM_any_kernel_tool__qqbot__{"any:kernel_tool->qqbot.*"}
    TGT_qqbot__[("qqbot.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__qqbot__
    PERM_any_kernel_tool__qqbot__ -->|"allow"| TGT_qqbot__
    ACT_any(["any"])
    PERM_any_kernel_tool__remote__{"any:kernel_tool->remote.*"}
    TGT_remote__[("remote.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__remote__
    PERM_any_kernel_tool__remote__ -->|"allow"| TGT_remote__
    ACT_any(["any"])
    PERM_any_kernel_tool__review__{"any:kernel_tool->review.*"}
    TGT_review__[("review.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__review__
    PERM_any_kernel_tool__review__ -->|"allow"| TGT_review__
    ACT_any(["any"])
    PERM_any_kernel_tool__schedule__{"any:kernel_tool->schedule.*"}
    TGT_schedule__[("schedule.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__schedule__
    PERM_any_kernel_tool__schedule__ -->|"allow"| TGT_schedule__
    ACT_any(["any"])
    PERM_any_kernel_tool__scope__{"any:kernel_tool->scope.*"}
    TGT_scope__[("scope.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__scope__
    PERM_any_kernel_tool__scope__ -->|"allow"| TGT_scope__
    ACT_any(["any"])
    PERM_any_kernel_tool__session__{"any:kernel_tool->session.*"}
    TGT_session__[("session.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__session__
    PERM_any_kernel_tool__session__ -->|"allow"| TGT_session__
    ACT_any(["any"])
    PERM_any_kernel_tool__swarm__{"any:kernel_tool->swarm.*"}
    TGT_swarm__[("swarm.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__swarm__
    PERM_any_kernel_tool__swarm__ -->|"allow"| TGT_swarm__
    ACT_any(["any"])
    PERM_any_kernel_tool__task__{"any:kernel_tool->task.*"}
    TGT_task__[("task.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__task__
    PERM_any_kernel_tool__task__ -->|"allow"| TGT_task__
    ACT_any(["any"])
    PERM_any_kernel_tool__tech_master__{"any:kernel_tool->tech_master.*"}
    TGT_tech_master__[("tech_master.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__tech_master__
    PERM_any_kernel_tool__tech_master__ -->|"allow"| TGT_tech_master__
    ACT_any(["any"])
    PERM_any_kernel_tool__ticket__{"any:kernel_tool->ticket.*"}
    TGT_ticket__[("ticket.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__ticket__
    PERM_any_kernel_tool__ticket__ -->|"allow"| TGT_ticket__
    ACT_any(["any"])
    PERM_any_kernel_tool__timer__{"any:kernel_tool->timer.*"}
    TGT_timer__[("timer.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__timer__
    PERM_any_kernel_tool__timer__ -->|"allow"| TGT_timer__
    ACT_any(["any"])
    PERM_any_kernel_tool__tool__{"any:kernel_tool->tool.*"}
    TGT_tool__[("tool.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__tool__
    PERM_any_kernel_tool__tool__ -->|"allow"| TGT_tool__
    ACT_any(["any"])
    PERM_any_kernel_tool__turn__{"any:kernel_tool->turn.*"}
    TGT_turn__[("turn.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__turn__
    PERM_any_kernel_tool__turn__ -->|"allow"| TGT_turn__
    ACT_any(["any"])
    PERM_any_kernel_tool__user__{"any:kernel_tool->user.*"}
    TGT_user__[("user.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__user__
    PERM_any_kernel_tool__user__ -->|"allow"| TGT_user__
    ACT_any(["any"])
    PERM_any_kernel_tool__vault__{"any:kernel_tool->vault.*"}
    TGT_vault__[("vault.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__vault__
    PERM_any_kernel_tool__vault__ -->|"allow"| TGT_vault__
    ACT_any(["any"])
    PERM_any_kernel_tool__vdag__{"any:kernel_tool->vdag.*"}
    TGT_vdag__[("vdag.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__vdag__
    PERM_any_kernel_tool__vdag__ -->|"allow"| TGT_vdag__
    ACT_any(["any"])
    PERM_any_kernel_tool__vscreen__{"any:kernel_tool->vscreen.*"}
    TGT_vscreen__[("vscreen.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__vscreen__
    PERM_any_kernel_tool__vscreen__ -->|"allow"| TGT_vscreen__
    ACT_any(["any"])
    PERM_any_kernel_tool__workspace__{"any:kernel_tool->workspace.*"}
    TGT_workspace__[("workspace.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__workspace__
    PERM_any_kernel_tool__workspace__ -->|"allow"| TGT_workspace__
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_op__resource___id_{"http_client:http_gateway->/api/op/{resource}/{id}"}
    TGT__api_op__resource___id_[("/api/op/{resource}/{id}")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_op__resource___id_
    PERM_http_client_http_gateway___api_op__resource___id_ -->|"allow"| TGT__api_op__resource___id_
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_query__resource___view_{"http_client:http_gateway->/api/query/{resource}/{view}"}
    TGT__api_query__resource___view_[("/api/query/{resource}/{view}")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_query__resource___view_
    PERM_http_client_http_gateway___api_query__resource___view_ -->|"allow"| TGT__api_query__resource___view_
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___acp{"http_client:http_gateway->/acp"}
    TGT__acp[("/acp")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___acp
    PERM_http_client_http_gateway___acp -->|"allow"| TGT__acp
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___acp_events{"http_client:http_gateway->/acp/events"}
    TGT__acp_events[("/acp/events")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___acp_events
    PERM_http_client_http_gateway___acp_events -->|"allow"| TGT__acp_events
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_meta{"http_client:http_gateway->/api/meta"}
    TGT__api_meta[("/api/meta")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_meta
    PERM_http_client_http_gateway___api_meta -->|"allow"| TGT__api_meta
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_nodes{"http_client:http_gateway->/api/nodes"}
    TGT__api_nodes[("/api/nodes")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_nodes
    PERM_http_client_http_gateway___api_nodes -->|"allow"| TGT__api_nodes
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_nodes_metrics{"http_client:http_gateway->/api/nodes/metrics"}
    TGT__api_nodes_metrics[("/api/nodes/metrics")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_nodes_metrics
    PERM_http_client_http_gateway___api_nodes_metrics -->|"allow"| TGT__api_nodes_metrics
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_nodes__node_id__proxy___rest{"http_client:http_gateway->/api/nodes/{node_id}/proxy/{*rest}"}
    TGT__api_nodes__node_id__proxy___rest_[("/api/nodes/{node_id}/proxy/{*rest}")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_nodes__node_id__proxy___rest
    PERM_http_client_http_gateway___api_nodes__node_id__proxy___rest -->|"allow"| TGT__api_nodes__node_id__proxy___rest_
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_nodes__node_id__upgrade{"http_client:http_gateway->/api/nodes/{node_id}/upgrade"}
    TGT__api_nodes__node_id__upgrade[("/api/nodes/{node_id}/upgrade")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_nodes__node_id__upgrade
    PERM_http_client_http_gateway___api_nodes__node_id__upgrade -->|"allow"| TGT__api_nodes__node_id__upgrade
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_nodes_upgrade_all{"http_client:http_gateway->/api/nodes/upgrade-all"}
    TGT__api_nodes_upgrade_all[("/api/nodes/upgrade-all")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_nodes_upgrade_all
    PERM_http_client_http_gateway___api_nodes_upgrade_all -->|"allow"| TGT__api_nodes_upgrade_all
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_daemon_releases_artifacts{"http_client:http_gateway->/api/daemon/releases/artifacts"}
    TGT__api_daemon_releases_artifacts[("/api/daemon/releases/artifacts")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_daemon_releases_artifacts
    PERM_http_client_http_gateway___api_daemon_releases_artifacts -->|"allow"| TGT__api_daemon_releases_artifacts
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_daemon_releases_artifacts__o{"http_client:http_gateway->/api/daemon/releases/artifacts/{os}/{arch}"}
    TGT__api_daemon_releases_artifacts__os___arch_[("/api/daemon/releases/artifacts/{os}/{arch}")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_daemon_releases_artifacts__o
    PERM_http_client_http_gateway___api_daemon_releases_artifacts__o -->|"allow"| TGT__api_daemon_releases_artifacts__os___arch_
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_daemon_releases_download__os{"http_client:http_gateway->/api/daemon/releases/download/{os}/{arch}"}
    TGT__api_daemon_releases_download__os___arch_[("/api/daemon/releases/download/{os}/{arch}")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_daemon_releases_download__os
    PERM_http_client_http_gateway___api_daemon_releases_download__os -->|"allow"| TGT__api_daemon_releases_download__os___arch_
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_daemon_releases_ui_bundle{"http_client:http_gateway->/api/daemon/releases/ui-bundle"}
    TGT__api_daemon_releases_ui_bundle[("/api/daemon/releases/ui-bundle")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_daemon_releases_ui_bundle
    PERM_http_client_http_gateway___api_daemon_releases_ui_bundle -->|"allow"| TGT__api_daemon_releases_ui_bundle
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_daemon_update_status{"http_client:http_gateway->/api/daemon/update/status"}
    TGT__api_daemon_update_status[("/api/daemon/update/status")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_daemon_update_status
    PERM_http_client_http_gateway___api_daemon_update_status -->|"allow"| TGT__api_daemon_update_status
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_daemon_update_stage{"http_client:http_gateway->/api/daemon/update/stage"}
    TGT__api_daemon_update_stage[("/api/daemon/update/stage")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_daemon_update_stage
    PERM_http_client_http_gateway___api_daemon_update_stage -->|"allow"| TGT__api_daemon_update_stage
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_daemon_update_notify{"http_client:http_gateway->/api/daemon/update/notify"}
    TGT__api_daemon_update_notify[("/api/daemon/update/notify")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_daemon_update_notify
    PERM_http_client_http_gateway___api_daemon_update_notify -->|"allow"| TGT__api_daemon_update_notify
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_daemon_update_pull{"http_client:http_gateway->/api/daemon/update/pull"}
    TGT__api_daemon_update_pull[("/api/daemon/update/pull")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_daemon_update_pull
    PERM_http_client_http_gateway___api_daemon_update_pull -->|"allow"| TGT__api_daemon_update_pull
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_daemon_upgrade{"http_client:http_gateway->/api/daemon/upgrade"}
    TGT__api_daemon_upgrade[("/api/daemon/upgrade")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_daemon_upgrade
    PERM_http_client_http_gateway___api_daemon_upgrade -->|"allow"| TGT__api_daemon_upgrade
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_cluster_envelope{"http_client:http_gateway->/api/cluster/envelope"}
    TGT__api_cluster_envelope[("/api/cluster/envelope")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_cluster_envelope
    PERM_http_client_http_gateway___api_cluster_envelope -->|"allow"| TGT__api_cluster_envelope
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_cluster_provider_error{"http_client:http_gateway->/api/cluster/provider-error"}
    TGT__api_cluster_provider_error[("/api/cluster/provider-error")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_cluster_provider_error
    PERM_http_client_http_gateway___api_cluster_provider_error -->|"allow"| TGT__api_cluster_provider_error
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_qqbot_inbound{"http_client:http_gateway->/api/qqbot/inbound"}
    TGT__api_qqbot_inbound[("/api/qqbot/inbound")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_qqbot_inbound
    PERM_http_client_http_gateway___api_qqbot_inbound -->|"allow"| TGT__api_qqbot_inbound
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_patrol__project_id__receive{"http_client:http_gateway->/api/patrol/{project_id}/receive"}
    TGT__api_patrol__project_id__receive[("/api/patrol/{project_id}/receive")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_patrol__project_id__receive
    PERM_http_client_http_gateway___api_patrol__project_id__receive -->|"allow"| TGT__api_patrol__project_id__receive
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_patrol_events{"http_client:http_gateway->/api/patrol/events"}
    TGT__api_patrol_events[("/api/patrol/events")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_patrol_events
    PERM_http_client_http_gateway___api_patrol_events -->|"allow"| TGT__api_patrol_events
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_browser_nodes{"http_client:http_gateway->/api/browser/nodes"}
    TGT__api_browser_nodes[("/api/browser/nodes")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_browser_nodes
    PERM_http_client_http_gateway___api_browser_nodes -->|"allow"| TGT__api_browser_nodes
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_browser_op{"http_client:http_gateway->/api/browser/op"}
    TGT__api_browser_op[("/api/browser/op")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_browser_op
    PERM_http_client_http_gateway___api_browser_op -->|"allow"| TGT__api_browser_op
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_browser_frame{"http_client:http_gateway->/api/browser/frame"}
    TGT__api_browser_frame[("/api/browser/frame")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_browser_frame
    PERM_http_client_http_gateway___api_browser_frame -->|"allow"| TGT__api_browser_frame
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_browser_input{"http_client:http_gateway->/api/browser/input"}
    TGT__api_browser_input[("/api/browser/input")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_browser_input
    PERM_http_client_http_gateway___api_browser_input -->|"allow"| TGT__api_browser_input
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_browser_takeover_intent{"http_client:http_gateway->/api/browser/takeover-intent"}
    TGT__api_browser_takeover_intent[("/api/browser/takeover-intent")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_browser_takeover_intent
    PERM_http_client_http_gateway___api_browser_takeover_intent -->|"allow"| TGT__api_browser_takeover_intent
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_health{"http_client:http_gateway->/api/health"}
    TGT__api_health[("/api/health")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_health
    PERM_http_client_http_gateway___api_health -->|"allow"| TGT__api_health
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_liveness{"http_client:http_gateway->/api/liveness"}
    TGT__api_liveness[("/api/liveness")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_liveness
    PERM_http_client_http_gateway___api_liveness -->|"allow"| TGT__api_liveness
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_state_snapshot{"http_client:http_gateway->/api/state/snapshot"}
    TGT__api_state_snapshot[("/api/state/snapshot")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_state_snapshot
    PERM_http_client_http_gateway___api_state_snapshot -->|"allow"| TGT__api_state_snapshot
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_runtime_status{"http_client:http_gateway->/api/runtime/status"}
    TGT__api_runtime_status[("/api/runtime/status")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_runtime_status
    PERM_http_client_http_gateway___api_runtime_status -->|"allow"| TGT__api_runtime_status
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_events{"http_client:http_gateway->/api/events"}
    TGT__api_events[("/api/events")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_events
    PERM_http_client_http_gateway___api_events -->|"allow"| TGT__api_events
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_providers{"http_client:http_gateway->/api/providers"}
    TGT__api_providers[("/api/providers")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_providers
    PERM_http_client_http_gateway___api_providers -->|"allow"| TGT__api_providers
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_providers_health{"http_client:http_gateway->/api/providers/health"}
    TGT__api_providers_health[("/api/providers/health")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_providers_health
    PERM_http_client_http_gateway___api_providers_health -->|"allow"| TGT__api_providers_health
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_stats_usage{"http_client:http_gateway->/api/stats/usage"}
    TGT__api_stats_usage[("/api/stats/usage")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_stats_usage
    PERM_http_client_http_gateway___api_stats_usage -->|"allow"| TGT__api_stats_usage
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_system_metrics{"http_client:http_gateway->/api/system/metrics"}
    TGT__api_system_metrics[("/api/system/metrics")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_system_metrics
    PERM_http_client_http_gateway___api_system_metrics -->|"allow"| TGT__api_system_metrics
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_system_ui_schema{"http_client:http_gateway->/api/system/ui-schema"}
    TGT__api_system_ui_schema[("/api/system/ui-schema")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_system_ui_schema
    PERM_http_client_http_gateway___api_system_ui_schema -->|"allow"| TGT__api_system_ui_schema
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_projects__project_id__swarm_{"http_client:http_gateway->/api/projects/{project_id}/swarm-board"}
    TGT__api_projects__project_id__swarm_board[("/api/projects/{project_id}/swarm-board")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_projects__project_id__swarm_
    PERM_http_client_http_gateway___api_projects__project_id__swarm_ -->|"allow"| TGT__api_projects__project_id__swarm_board
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_safety_guard{"http_client:http_gateway->/api/safety-guard"}
    TGT__api_safety_guard[("/api/safety-guard")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_safety_guard
    PERM_http_client_http_gateway___api_safety_guard -->|"allow"| TGT__api_safety_guard
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_android_storage_policy{"http_client:http_gateway->/api/android/storage-policy"}
    TGT__api_android_storage_policy[("/api/android/storage-policy")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_android_storage_policy
    PERM_http_client_http_gateway___api_android_storage_policy -->|"allow"| TGT__api_android_storage_policy
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_android_storage_usage{"http_client:http_gateway->/api/android/storage/usage"}
    TGT__api_android_storage_usage[("/api/android/storage/usage")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_android_storage_usage
    PERM_http_client_http_gateway___api_android_storage_usage -->|"allow"| TGT__api_android_storage_usage
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_android_storage_list{"http_client:http_gateway->/api/android/storage/list"}
    TGT__api_android_storage_list[("/api/android/storage/list")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_android_storage_list
    PERM_http_client_http_gateway___api_android_storage_list -->|"allow"| TGT__api_android_storage_list
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_android_storage_read{"http_client:http_gateway->/api/android/storage/read"}
    TGT__api_android_storage_read[("/api/android/storage/read")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_android_storage_read
    PERM_http_client_http_gateway___api_android_storage_read -->|"allow"| TGT__api_android_storage_read
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_android_storage_cleanup{"http_client:http_gateway->/api/android/storage/cleanup"}
    TGT__api_android_storage_cleanup[("/api/android/storage/cleanup")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_android_storage_cleanup
    PERM_http_client_http_gateway___api_android_storage_cleanup -->|"allow"| TGT__api_android_storage_cleanup
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_android_device_security{"http_client:http_gateway->/api/android/device-security"}
    TGT__api_android_device_security[("/api/android/device-security")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_android_device_security
    PERM_http_client_http_gateway___api_android_device_security -->|"allow"| TGT__api_android_device_security
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_android_sandbox_status{"http_client:http_gateway->/api/android/sandbox/status"}
    TGT__api_android_sandbox_status[("/api/android/sandbox/status")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_android_sandbox_status
    PERM_http_client_http_gateway___api_android_sandbox_status -->|"allow"| TGT__api_android_sandbox_status
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_android_sandbox_toggle{"http_client:http_gateway->/api/android/sandbox/toggle"}
    TGT__api_android_sandbox_toggle[("/api/android/sandbox/toggle")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_android_sandbox_toggle
    PERM_http_client_http_gateway___api_android_sandbox_toggle -->|"allow"| TGT__api_android_sandbox_toggle
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_android_sandbox_exec{"http_client:http_gateway->/api/android/sandbox/exec"}
    TGT__api_android_sandbox_exec[("/api/android/sandbox/exec")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_android_sandbox_exec
    PERM_http_client_http_gateway___api_android_sandbox_exec -->|"allow"| TGT__api_android_sandbox_exec
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_android_sandbox_mirror{"http_client:http_gateway->/api/android/sandbox/mirror"}
    TGT__api_android_sandbox_mirror[("/api/android/sandbox/mirror")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_android_sandbox_mirror
    PERM_http_client_http_gateway___api_android_sandbox_mirror -->|"allow"| TGT__api_android_sandbox_mirror
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_android_sandbox_reset{"http_client:http_gateway->/api/android/sandbox/reset"}
    TGT__api_android_sandbox_reset[("/api/android/sandbox/reset")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_android_sandbox_reset
    PERM_http_client_http_gateway___api_android_sandbox_reset -->|"allow"| TGT__api_android_sandbox_reset
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_android_a11y_status{"http_client:http_gateway->/api/android/a11y/status"}
    TGT__api_android_a11y_status[("/api/android/a11y/status")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_android_a11y_status
    PERM_http_client_http_gateway___api_android_a11y_status -->|"allow"| TGT__api_android_a11y_status
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_android_a11y_action{"http_client:http_gateway->/api/android/a11y/action"}
    TGT__api_android_a11y_action[("/api/android/a11y/action")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_android_a11y_action
    PERM_http_client_http_gateway___api_android_a11y_action -->|"allow"| TGT__api_android_a11y_action
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_android_browser_status{"http_client:http_gateway->/api/android/browser/status"}
    TGT__api_android_browser_status[("/api/android/browser/status")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_android_browser_status
    PERM_http_client_http_gateway___api_android_browser_status -->|"allow"| TGT__api_android_browser_status
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_android_browser_op{"http_client:http_gateway->/api/android/browser/op"}
    TGT__api_android_browser_op[("/api/android/browser/op")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_android_browser_op
    PERM_http_client_http_gateway___api_android_browser_op -->|"allow"| TGT__api_android_browser_op
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_android_browser_search{"http_client:http_gateway->/api/android/browser/search"}
    TGT__api_android_browser_search[("/api/android/browser/search")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_android_browser_search
    PERM_http_client_http_gateway___api_android_browser_search -->|"allow"| TGT__api_android_browser_search
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_vscreen_status{"http_client:http_gateway->/api/vscreen/status"}
    TGT__api_vscreen_status[("/api/vscreen/status")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_vscreen_status
    PERM_http_client_http_gateway___api_vscreen_status -->|"allow"| TGT__api_vscreen_status
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_vscreen_create{"http_client:http_gateway->/api/vscreen/create"}
    TGT__api_vscreen_create[("/api/vscreen/create")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_vscreen_create
    PERM_http_client_http_gateway___api_vscreen_create -->|"allow"| TGT__api_vscreen_create
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_vscreen_destroy{"http_client:http_gateway->/api/vscreen/destroy"}
    TGT__api_vscreen_destroy[("/api/vscreen/destroy")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_vscreen_destroy
    PERM_http_client_http_gateway___api_vscreen_destroy -->|"allow"| TGT__api_vscreen_destroy
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_vscreen_launch{"http_client:http_gateway->/api/vscreen/launch"}
    TGT__api_vscreen_launch[("/api/vscreen/launch")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_vscreen_launch
    PERM_http_client_http_gateway___api_vscreen_launch -->|"allow"| TGT__api_vscreen_launch
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_vscreen_observe{"http_client:http_gateway->/api/vscreen/observe"}
    TGT__api_vscreen_observe[("/api/vscreen/observe")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_vscreen_observe
    PERM_http_client_http_gateway___api_vscreen_observe -->|"allow"| TGT__api_vscreen_observe
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_vscreen_act{"http_client:http_gateway->/api/vscreen/act"}
    TGT__api_vscreen_act[("/api/vscreen/act")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_vscreen_act
    PERM_http_client_http_gateway___api_vscreen_act -->|"allow"| TGT__api_vscreen_act
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_zterm_status{"http_client:http_gateway->/api/zterm/status"}
    TGT__api_zterm_status[("/api/zterm/status")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_zterm_status
    PERM_http_client_http_gateway___api_zterm_status -->|"allow"| TGT__api_zterm_status
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_zterm_login{"http_client:http_gateway->/api/zterm/login"}
    TGT__api_zterm_login[("/api/zterm/login")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_zterm_login
    PERM_http_client_http_gateway___api_zterm_login -->|"allow"| TGT__api_zterm_login
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_zterm_logout{"http_client:http_gateway->/api/zterm/logout"}
    TGT__api_zterm_logout[("/api/zterm/logout")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_zterm_logout
    PERM_http_client_http_gateway___api_zterm_logout -->|"allow"| TGT__api_zterm_logout
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_zterm_machines{"http_client:http_gateway->/api/zterm/machines"}
    TGT__api_zterm_machines[("/api/zterm/machines")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_zterm_machines
    PERM_http_client_http_gateway___api_zterm_machines -->|"allow"| TGT__api_zterm_machines
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_zterm_exec{"http_client:http_gateway->/api/zterm/exec"}
    TGT__api_zterm_exec[("/api/zterm/exec")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_zterm_exec
    PERM_http_client_http_gateway___api_zterm_exec -->|"allow"| TGT__api_zterm_exec
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_zterm_peer_exec{"http_client:http_gateway->/api/zterm/peer-exec"}
    TGT__api_zterm_peer_exec[("/api/zterm/peer-exec")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_zterm_peer_exec
    PERM_http_client_http_gateway___api_zterm_peer_exec -->|"allow"| TGT__api_zterm_peer_exec
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_mcp_servers{"http_client:http_gateway->/api/mcp/servers"}
    TGT__api_mcp_servers[("/api/mcp/servers")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_mcp_servers
    PERM_http_client_http_gateway___api_mcp_servers -->|"allow"| TGT__api_mcp_servers
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_skills{"http_client:http_gateway->/api/skills"}
    TGT__api_skills[("/api/skills")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_skills
    PERM_http_client_http_gateway___api_skills -->|"allow"| TGT__api_skills
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_mcp_servers__name_{"http_client:http_gateway->/api/mcp/servers/{name}"}
    TGT__api_mcp_servers__name_[("/api/mcp/servers/{name}")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_mcp_servers__name_
    PERM_http_client_http_gateway___api_mcp_servers__name_ -->|"allow"| TGT__api_mcp_servers__name_
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_mcp_servers__name__probe{"http_client:http_gateway->/api/mcp/servers/{name}/probe"}
    TGT__api_mcp_servers__name__probe[("/api/mcp/servers/{name}/probe")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_mcp_servers__name__probe
    PERM_http_client_http_gateway___api_mcp_servers__name__probe -->|"allow"| TGT__api_mcp_servers__name__probe
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_mcp_servers__name__events{"http_client:http_gateway->/api/mcp/servers/{name}/events"}
    TGT__api_mcp_servers__name__events[("/api/mcp/servers/{name}/events")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_mcp_servers__name__events
    PERM_http_client_http_gateway___api_mcp_servers__name__events -->|"allow"| TGT__api_mcp_servers__name__events
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_mcp_event_subscriptions{"http_client:http_gateway->/api/mcp/event-subscriptions"}
    TGT__api_mcp_event_subscriptions[("/api/mcp/event-subscriptions")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_mcp_event_subscriptions
    PERM_http_client_http_gateway___api_mcp_event_subscriptions -->|"allow"| TGT__api_mcp_event_subscriptions
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_mcp_event_subscriptions__id_{"http_client:http_gateway->/api/mcp/event-subscriptions/{id}"}
    TGT__api_mcp_event_subscriptions__id_[("/api/mcp/event-subscriptions/{id}")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_mcp_event_subscriptions__id_
    PERM_http_client_http_gateway___api_mcp_event_subscriptions__id_ -->|"allow"| TGT__api_mcp_event_subscriptions__id_
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_mcp_event_subscriptions__id_{"http_client:http_gateway->/api/mcp/event-subscriptions/{id}/pause"}
    TGT__api_mcp_event_subscriptions__id__pause[("/api/mcp/event-subscriptions/{id}/pause")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_mcp_event_subscriptions__id_
    PERM_http_client_http_gateway___api_mcp_event_subscriptions__id_ -->|"allow"| TGT__api_mcp_event_subscriptions__id__pause
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_mcp_event_subscriptions__id_{"http_client:http_gateway->/api/mcp/event-subscriptions/{id}/resume"}
    TGT__api_mcp_event_subscriptions__id__resume[("/api/mcp/event-subscriptions/{id}/resume")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_mcp_event_subscriptions__id_
    PERM_http_client_http_gateway___api_mcp_event_subscriptions__id_ -->|"allow"| TGT__api_mcp_event_subscriptions__id__resume
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_mcp_webhooks__subscription_i{"http_client:http_gateway->/api/mcp/webhooks/{subscription_id}"}
    TGT__api_mcp_webhooks__subscription_id_[("/api/mcp/webhooks/{subscription_id}")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_mcp_webhooks__subscription_i
    PERM_http_client_http_gateway___api_mcp_webhooks__subscription_i -->|"allow"| TGT__api_mcp_webhooks__subscription_id_
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_mcp_external_candidates{"http_client:http_gateway->/api/mcp/external-candidates"}
    TGT__api_mcp_external_candidates[("/api/mcp/external-candidates")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_mcp_external_candidates
    PERM_http_client_http_gateway___api_mcp_external_candidates -->|"allow"| TGT__api_mcp_external_candidates
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_mcp_import{"http_client:http_gateway->/api/mcp/import"}
    TGT__api_mcp_import[("/api/mcp/import")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_mcp_import
    PERM_http_client_http_gateway___api_mcp_import -->|"allow"| TGT__api_mcp_import
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_workspaces{"http_client:http_gateway->/api/workspaces"}
    TGT__api_workspaces[("/api/workspaces")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_workspaces
    PERM_http_client_http_gateway___api_workspaces -->|"allow"| TGT__api_workspaces
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_agents__key__state{"http_client:http_gateway->/api/agents/{key}/state"}
    TGT__api_agents__key__state[("/api/agents/{key}/state")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_agents__key__state
    PERM_http_client_http_gateway___api_agents__key__state -->|"allow"| TGT__api_agents__key__state
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_agents__key__debug_context{"http_client:http_gateway->/api/agents/{key}/debug-context"}
    TGT__api_agents__key__debug_context[("/api/agents/{key}/debug-context")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_agents__key__debug_context
    PERM_http_client_http_gateway___api_agents__key__debug_context -->|"allow"| TGT__api_agents__key__debug_context
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_agents__key__paths{"http_client:http_gateway->/api/agents/{key}/paths"}
    TGT__api_agents__key__paths[("/api/agents/{key}/paths")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_agents__key__paths
    PERM_http_client_http_gateway___api_agents__key__paths -->|"allow"| TGT__api_agents__key__paths
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_approvals_inbox{"http_client:http_gateway->/api/approvals/inbox"}
    TGT__api_approvals_inbox[("/api/approvals/inbox")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_approvals_inbox
    PERM_http_client_http_gateway___api_approvals_inbox -->|"allow"| TGT__api_approvals_inbox
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_memory_pending{"http_client:http_gateway->/api/memory/pending"}
    TGT__api_memory_pending[("/api/memory/pending")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_memory_pending
    PERM_http_client_http_gateway___api_memory_pending -->|"allow"| TGT__api_memory_pending
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_bugs{"http_client:http_gateway->/api/bugs"}
    TGT__api_bugs[("/api/bugs")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_bugs
    PERM_http_client_http_gateway___api_bugs -->|"allow"| TGT__api_bugs
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_designs__design_id__document{"http_client:http_gateway->/api/designs/{design_id}/document"}
    TGT__api_designs__design_id__document[("/api/designs/{design_id}/document")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_designs__design_id__document
    PERM_http_client_http_gateway___api_designs__design_id__document -->|"allow"| TGT__api_designs__design_id__document
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_tasks{"http_client:http_gateway->/api/tasks"}
    TGT__api_tasks[("/api/tasks")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_tasks
    PERM_http_client_http_gateway___api_tasks -->|"allow"| TGT__api_tasks
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_tasks__id_{"http_client:http_gateway->/api/tasks/{id}"}
    TGT__api_tasks__id_[("/api/tasks/{id}")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_tasks__id_
    PERM_http_client_http_gateway___api_tasks__id_ -->|"allow"| TGT__api_tasks__id_
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_tasks__id__kernel_tool{"http_client:http_gateway->/api/tasks/{id}/kernel-tool"}
    TGT__api_tasks__id__kernel_tool[("/api/tasks/{id}/kernel-tool")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_tasks__id__kernel_tool
    PERM_http_client_http_gateway___api_tasks__id__kernel_tool -->|"allow"| TGT__api_tasks__id__kernel_tool
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_tasks__id__steer{"http_client:http_gateway->/api/tasks/{id}/steer"}
    TGT__api_tasks__id__steer[("/api/tasks/{id}/steer")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_tasks__id__steer
    PERM_http_client_http_gateway___api_tasks__id__steer -->|"allow"| TGT__api_tasks__id__steer
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_tasks__id__journal{"http_client:http_gateway->/api/tasks/{id}/journal"}
    TGT__api_tasks__id__journal[("/api/tasks/{id}/journal")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_tasks__id__journal
    PERM_http_client_http_gateway___api_tasks__id__journal -->|"allow"| TGT__api_tasks__id__journal
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_chat{"http_client:http_gateway->/api/chat"}
    TGT__api_chat[("/api/chat")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_chat
    PERM_http_client_http_gateway___api_chat -->|"allow"| TGT__api_chat
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_chat_history{"http_client:http_gateway->/api/chat/history"}
    TGT__api_chat_history[("/api/chat/history")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_chat_history
    PERM_http_client_http_gateway___api_chat_history -->|"allow"| TGT__api_chat_history
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___api_chat_sessions_search{"http_client:http_gateway->/api/chat/sessions/search"}
    TGT__api_chat_sessions_search[("/api/chat/sessions/search")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_chat_sessions_search
    PERM_http_client_http_gateway___api_chat_sessions_search -->|"allow"| TGT__api_chat_sessions_search
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___{"http_client:http_gateway->/"}
    TGT__[("/")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___
    PERM_http_client_http_gateway___ -->|"allow"| TGT__
    ACT_http_client(["http_client"])
    PERM_http_client_http_gateway___updates__file_{"http_client:http_gateway->/updates/{file}"}
    TGT__updates__file_[("/updates/{file}")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___updates__file_
    PERM_http_client_http_gateway___updates__file_ -->|"allow"| TGT__updates__file_
    ACT_external_acp(["external_acp"])
    PERM_external_acp_acp_jsonrpc__initialize{"external_acp:acp_jsonrpc->initialize"}
    TGT_initialize[("initialize")]
    ACT_external_acp -->|"acp_jsonrpc"| PERM_external_acp_acp_jsonrpc__initialize
    PERM_external_acp_acp_jsonrpc__initialize -->|"allow"| TGT_initialize
    ACT_external_acp(["external_acp"])
    PERM_external_acp_acp_jsonrpc__session_new{"external_acp:acp_jsonrpc->session/new"}
    TGT_session_new[("session/new")]
    ACT_external_acp -->|"acp_jsonrpc"| PERM_external_acp_acp_jsonrpc__session_new
    PERM_external_acp_acp_jsonrpc__session_new -->|"allow"| TGT_session_new
    ACT_external_acp(["external_acp"])
    PERM_external_acp_acp_jsonrpc__session_load{"external_acp:acp_jsonrpc->session/load"}
    TGT_session_load[("session/load")]
    ACT_external_acp -->|"acp_jsonrpc"| PERM_external_acp_acp_jsonrpc__session_load
    PERM_external_acp_acp_jsonrpc__session_load -->|"allow"| TGT_session_load
    ACT_external_acp(["external_acp"])
    PERM_external_acp_acp_jsonrpc__session_prompt{"external_acp:acp_jsonrpc->session/prompt"}
    TGT_session_prompt[("session/prompt")]
    ACT_external_acp -->|"acp_jsonrpc"| PERM_external_acp_acp_jsonrpc__session_prompt
    PERM_external_acp_acp_jsonrpc__session_prompt -->|"allow"| TGT_session_prompt
    ACT_external_acp(["external_acp"])
    PERM_external_acp_acp_jsonrpc__session_cancel{"external_acp:acp_jsonrpc->session/cancel"}
    TGT_session_cancel[("session/cancel")]
    ACT_external_acp -->|"acp_jsonrpc"| PERM_external_acp_acp_jsonrpc__session_cancel
    PERM_external_acp_acp_jsonrpc__session_cancel -->|"allow"| TGT_session_cancel
    ACT_external_acp(["external_acp"])
    PERM_external_acp_acp_jsonrpc__session_permission_response{"external_acp:acp_jsonrpc->session/permission_response"}
    TGT_session_permission_response[("session/permission_response")]
    ACT_external_acp -->|"acp_jsonrpc"| PERM_external_acp_acp_jsonrpc__session_permission_response
    PERM_external_acp_acp_jsonrpc__session_permission_response -->|"allow"| TGT_session_permission_response
    ACT_external_acp(["external_acp"])
    PERM_external_acp_acp_jsonrpc__ha_approval_resolve{"external_acp:acp_jsonrpc->ha/approval.resolve"}
    TGT_ha_approval_resolve[("ha/approval.resolve")]
    ACT_external_acp -->|"acp_jsonrpc"| PERM_external_acp_acp_jsonrpc__ha_approval_resolve
    PERM_external_acp_acp_jsonrpc__ha_approval_resolve -->|"allow"| TGT_ha_approval_resolve
    ACT_external_acp(["external_acp"])
    PERM_external_acp_acp_jsonrpc__ha_meta{"external_acp:acp_jsonrpc->ha/meta"}
    TGT_ha_meta[("ha/meta")]
    ACT_external_acp -->|"acp_jsonrpc"| PERM_external_acp_acp_jsonrpc__ha_meta
    PERM_external_acp_acp_jsonrpc__ha_meta -->|"allow"| TGT_ha_meta
    ACT_external_acp(["external_acp"])
    PERM_external_acp_acp_jsonrpc__ha_cluster_status{"external_acp:acp_jsonrpc->ha/cluster.status"}
    TGT_ha_cluster_status[("ha/cluster.status")]
    ACT_external_acp -->|"acp_jsonrpc"| PERM_external_acp_acp_jsonrpc__ha_cluster_status
    PERM_external_acp_acp_jsonrpc__ha_cluster_status -->|"allow"| TGT_ha_cluster_status
    ACT_external_acp(["external_acp"])
    PERM_external_acp_acp_jsonrpc__ha_tasks_list{"external_acp:acp_jsonrpc->ha/tasks.list"}
    TGT_ha_tasks_list[("ha/tasks.list")]
    ACT_external_acp -->|"acp_jsonrpc"| PERM_external_acp_acp_jsonrpc__ha_tasks_list
    PERM_external_acp_acp_jsonrpc__ha_tasks_list -->|"allow"| TGT_ha_tasks_list
    ACT_cluster_peer(["cluster_peer"])
    PERM_cluster_peer_zterm_envelope__CLUSTER_PROTOCOL_VERSION{"cluster_peer:zterm_envelope->CLUSTER_PROTOCOL_VERSION"}
    TGT_CLUSTER_PROTOCOL_VERSION[("CLUSTER_PROTOCOL_VERSION")]
    ACT_cluster_peer -->|"zterm_envelope"| PERM_cluster_peer_zterm_envelope__CLUSTER_PROTOCOL_VERSION
    PERM_cluster_peer_zterm_envelope__CLUSTER_PROTOCOL_VERSION -->|"allow"| TGT_CLUSTER_PROTOCOL_VERSION
    ACT_cluster_peer(["cluster_peer"])
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_DISPATCH_PROTOC{"cluster_peer:zterm_envelope->CLUSTER_TICKET_DISPATCH_PROTOCOL"}
    TGT_CLUSTER_TICKET_DISPATCH_PROTOCOL[("CLUSTER_TICKET_DISPATCH_PROTOCOL")]
    ACT_cluster_peer -->|"zterm_envelope"| PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_DISPATCH_PROTOC
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_DISPATCH_PROTOC -->|"allow"| TGT_CLUSTER_TICKET_DISPATCH_PROTOCOL
    ACT_cluster_peer(["cluster_peer"])
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_REPORT_PROTOCOL{"cluster_peer:zterm_envelope->CLUSTER_TICKET_REPORT_PROTOCOL"}
    TGT_CLUSTER_TICKET_REPORT_PROTOCOL[("CLUSTER_TICKET_REPORT_PROTOCOL")]
    ACT_cluster_peer -->|"zterm_envelope"| PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_REPORT_PROTOCOL
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_REPORT_PROTOCOL -->|"allow"| TGT_CLUSTER_TICKET_REPORT_PROTOCOL
    ACT_cluster_peer(["cluster_peer"])
    PERM_cluster_peer_zterm_envelope__qqbot_send{"cluster_peer:zterm_envelope->qqbot.send"}
    TGT_qqbot_send[("qqbot.send")]
    ACT_cluster_peer -->|"zterm_envelope"| PERM_cluster_peer_zterm_envelope__qqbot_send
    PERM_cluster_peer_zterm_envelope__qqbot_send -->|"allow"| TGT_qqbot_send
    ACT_cluster_peer(["cluster_peer"])
    PERM_cluster_peer_zterm_envelope__qqbot_inbound{"cluster_peer:zterm_envelope->qqbot.inbound"}
    TGT_qqbot_inbound[("qqbot.inbound")]
    ACT_cluster_peer -->|"zterm_envelope"| PERM_cluster_peer_zterm_envelope__qqbot_inbound
    PERM_cluster_peer_zterm_envelope__qqbot_inbound -->|"allow"| TGT_qqbot_inbound
    ACT_cluster_peer(["cluster_peer"])
    PERM_cluster_peer_zterm_envelope__provider_error{"cluster_peer:zterm_envelope->provider.error"}
    TGT_provider_error[("provider.error")]
    ACT_cluster_peer -->|"zterm_envelope"| PERM_cluster_peer_zterm_envelope__provider_error
    PERM_cluster_peer_zterm_envelope__provider_error -->|"allow"| TGT_provider_error
    ACT_cluster_peer(["cluster_peer"])
    PERM_cluster_peer_zterm_envelope__workspace_sync{"cluster_peer:zterm_envelope->workspace.sync"}
    TGT_workspace_sync[("workspace.sync")]
    ACT_cluster_peer -->|"zterm_envelope"| PERM_cluster_peer_zterm_envelope__workspace_sync
    PERM_cluster_peer_zterm_envelope__workspace_sync -->|"allow"| TGT_workspace_sync
    ACT_cluster_peer(["cluster_peer"])
    PERM_cluster_peer_zterm_envelope__ticket_create{"cluster_peer:zterm_envelope->ticket.create"}
    TGT_ticket_create[("ticket.create")]
    ACT_cluster_peer -->|"zterm_envelope"| PERM_cluster_peer_zterm_envelope__ticket_create
    PERM_cluster_peer_zterm_envelope__ticket_create -->|"allow"| TGT_ticket_create
    ACT_cluster_peer(["cluster_peer"])
    PERM_cluster_peer_zterm_envelope__ticket_resolved{"cluster_peer:zterm_envelope->ticket.resolved"}
    TGT_ticket_resolved[("ticket.resolved")]
    ACT_cluster_peer -->|"zterm_envelope"| PERM_cluster_peer_zterm_envelope__ticket_resolved
    PERM_cluster_peer_zterm_envelope__ticket_resolved -->|"allow"| TGT_ticket_resolved
    ACT_cluster_peer(["cluster_peer"])
    PERM_cluster_peer_zterm_envelope__ticket_rejected{"cluster_peer:zterm_envelope->ticket.rejected"}
    TGT_ticket_rejected[("ticket.rejected")]
    ACT_cluster_peer -->|"zterm_envelope"| PERM_cluster_peer_zterm_envelope__ticket_rejected
    PERM_cluster_peer_zterm_envelope__ticket_rejected -->|"allow"| TGT_ticket_rejected
    ACT_cluster_peer(["cluster_peer"])
    PERM_cluster_peer_zterm_envelope__comm_send{"cluster_peer:zterm_envelope->comm.send"}
    TGT_comm_send[("comm.send")]
    ACT_cluster_peer -->|"zterm_envelope"| PERM_cluster_peer_zterm_envelope__comm_send
    PERM_cluster_peer_zterm_envelope__comm_send -->|"allow"| TGT_comm_send
    ACT_cluster_peer(["cluster_peer"])
    PERM_cluster_peer_zterm_envelope__remote_ask_ceo{"cluster_peer:zterm_envelope->remote.ask_ceo"}
    TGT_remote_ask_ceo[("remote.ask_ceo")]
    ACT_cluster_peer -->|"zterm_envelope"| PERM_cluster_peer_zterm_envelope__remote_ask_ceo
    PERM_cluster_peer_zterm_envelope__remote_ask_ceo -->|"allow"| TGT_remote_ask_ceo
    ACT_cluster_peer(["cluster_peer"])
    PERM_cluster_peer_zterm_envelope__ZTERM_HTTP_REQ_TOPIC{"cluster_peer:zterm_envelope->ZTERM_HTTP_REQ_TOPIC"}
    TGT_ZTERM_HTTP_REQ_TOPIC[("ZTERM_HTTP_REQ_TOPIC")]
    ACT_cluster_peer -->|"zterm_envelope"| PERM_cluster_peer_zterm_envelope__ZTERM_HTTP_REQ_TOPIC
    PERM_cluster_peer_zterm_envelope__ZTERM_HTTP_REQ_TOPIC -->|"allow"| TGT_ZTERM_HTTP_REQ_TOPIC
    ACT_cluster_peer(["cluster_peer"])
    PERM_cluster_peer_zterm_envelope__ZTERM_UDP_OFFER_TOPIC{"cluster_peer:zterm_envelope->ZTERM_UDP_OFFER_TOPIC"}
    TGT_ZTERM_UDP_OFFER_TOPIC[("ZTERM_UDP_OFFER_TOPIC")]
    ACT_cluster_peer -->|"zterm_envelope"| PERM_cluster_peer_zterm_envelope__ZTERM_UDP_OFFER_TOPIC
    PERM_cluster_peer_zterm_envelope__ZTERM_UDP_OFFER_TOPIC -->|"allow"| TGT_ZTERM_UDP_OFFER_TOPIC
    ACT_cluster_peer(["cluster_peer"])
    PERM_cluster_peer_zterm_envelope__ZTERM_UDP_ANSWER_TOPIC{"cluster_peer:zterm_envelope->ZTERM_UDP_ANSWER_TOPIC"}
    TGT_ZTERM_UDP_ANSWER_TOPIC[("ZTERM_UDP_ANSWER_TOPIC")]
    ACT_cluster_peer -->|"zterm_envelope"| PERM_cluster_peer_zterm_envelope__ZTERM_UDP_ANSWER_TOPIC
    PERM_cluster_peer_zterm_envelope__ZTERM_UDP_ANSWER_TOPIC -->|"allow"| TGT_ZTERM_UDP_ANSWER_TOPIC
    ACT_cluster_peer(["cluster_peer"])
    PERM_cluster_peer_zterm_envelope__ZTERM_HTTP_RESP_TOPIC{"cluster_peer:zterm_envelope->ZTERM_HTTP_RESP_TOPIC"}
    TGT_ZTERM_HTTP_RESP_TOPIC[("ZTERM_HTTP_RESP_TOPIC")]
    ACT_cluster_peer -->|"zterm_envelope"| PERM_cluster_peer_zterm_envelope__ZTERM_HTTP_RESP_TOPIC
    PERM_cluster_peer_zterm_envelope__ZTERM_HTTP_RESP_TOPIC -->|"allow"| TGT_ZTERM_HTTP_RESP_TOPIC
    ACT_cluster_peer(["cluster_peer"])
    PERM_cluster_peer_zterm_envelope__ZTERM_SSE_SUB_TOPIC{"cluster_peer:zterm_envelope->ZTERM_SSE_SUB_TOPIC"}
    TGT_ZTERM_SSE_SUB_TOPIC[("ZTERM_SSE_SUB_TOPIC")]
    ACT_cluster_peer -->|"zterm_envelope"| PERM_cluster_peer_zterm_envelope__ZTERM_SSE_SUB_TOPIC
    PERM_cluster_peer_zterm_envelope__ZTERM_SSE_SUB_TOPIC -->|"allow"| TGT_ZTERM_SSE_SUB_TOPIC
    ACT_cluster_peer(["cluster_peer"])
    PERM_cluster_peer_zterm_envelope__ZTERM_SSE_EVENT_TOPIC{"cluster_peer:zterm_envelope->ZTERM_SSE_EVENT_TOPIC"}
    TGT_ZTERM_SSE_EVENT_TOPIC[("ZTERM_SSE_EVENT_TOPIC")]
    ACT_cluster_peer -->|"zterm_envelope"| PERM_cluster_peer_zterm_envelope__ZTERM_SSE_EVENT_TOPIC
    PERM_cluster_peer_zterm_envelope__ZTERM_SSE_EVENT_TOPIC -->|"allow"| TGT_ZTERM_SSE_EVENT_TOPIC
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
    ACT_Actor(["Actor"])
    PERM____deny{"*->deny"}
    TGT_Target[("Target")]
    ACT_Actor -->|"*"| PERM____deny
    PERM____deny -->|"deny"| TGT_Target
```
