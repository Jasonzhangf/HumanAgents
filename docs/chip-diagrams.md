## Global State Transition Graph (FSM)

```mermaid
stateDiagram-v2
    M_HeldInputs_S_Idle --> M_HeldInputs_S_Holding: "HeldInputs.PushDown"
    M_HeldInputs_S_Holding --> M_HeldInputs_S_Holding: "HeldInputs.PushDown"
    M_HeldInputs_S_Holding --> M_HeldInputs_S_Idle: "HeldInputs.PopLastUp"
    M_HeldInputs_S_Holding --> M_HeldInputs_S_Holding: "HeldInputs.PopMoreUp"
    M_HeldInputs_S_Idle --> M_HeldInputs_S_Idle: "HeldInputs.ReleaseAll"
    M_HeldInputs_S_Holding --> M_HeldInputs_S_Idle: "HeldInputs.ReleaseAll"
    [*] --> M_PortfolioGoal_S_Active
    M_PortfolioGoal_S_Active --> M_PortfolioGoal_S_Active: "PortfolioGoal.ActivateOrReopen"
    M_PortfolioGoal_S_Active --> M_PortfolioGoal_S_Waiting: "PortfolioGoal.MarkWaiting"
    M_PortfolioGoal_S_Active --> M_PortfolioGoal_S_Terminal: "PortfolioGoal.MarkTerminal"
    M_PortfolioGoal_S_Waiting --> M_PortfolioGoal_S_Active: "PortfolioGoal.ActivateOrReopen"
    M_PortfolioGoal_S_Waiting --> M_PortfolioGoal_S_Waiting: "PortfolioGoal.MarkWaiting"
    M_PortfolioGoal_S_Waiting --> M_PortfolioGoal_S_Terminal: "PortfolioGoal.MarkTerminal"
    M_PortfolioGoal_S_Terminal --> M_PortfolioGoal_S_Active: "PortfolioGoal.ActivateOrReopen"
    M_PortfolioGoal_S_Terminal --> M_PortfolioGoal_S_Waiting: "PortfolioGoal.MarkWaiting"
    M_PortfolioGoal_S_Terminal --> M_PortfolioGoal_S_Terminal: "PortfolioGoal.MarkTerminal"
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
    [*] --> M_LearnedPermission_S_Candidate
    M_LearnedPermission_S_Candidate --> M_LearnedPermission_S_Active: "LearnedPermission.ApprovePromote"
    M_LearnedPermission_S_Active --> M_LearnedPermission_S_Active: "LearnedPermission.ApprovePromote"
    M_LearnedPermission_S_Revoked --> M_LearnedPermission_S_Active: "LearnedPermission.ApprovePromote"
    M_LearnedPermission_S_Active --> M_LearnedPermission_S_Revoked: "LearnedPermission.HumanRejectTargetMatch"
    M_LearnedPermission_S_Active --> M_LearnedPermission_S_Revoked: "LearnedPermission.OneStrikeRevoke"
    M_LearnedPermission_S_Candidate --> M_LearnedPermission_S_Revoked: "LearnedPermission.OneStrikeRevoke"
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
    subgraph CIRC_SharedMainSessionClassifierChip["SharedMainSessionClassifierChip (cold: SharedChipPolicyTable)"]
        CIRC_SharedMainSessionClassifierChip_IN_task_snapshot_ref(["task_snapshot_ref"])
        CIRC_SharedMainSessionClassifierChip_ValidateSharedMainSessionCl["ValidateSharedMainSessionClassifierChip [Pure]"]
        CIRC_SharedMainSessionClassifierChip_SharedMainSessionClassifier["SharedMainSessionClassifierChip [Pure]"]
        CIRC_SharedMainSessionClassifierChip_OUT_shared_main_session_boo(["shared_main_session_bool"])
        CIRC_SharedMainSessionClassifierChip_IN_task_snapshot_ref -->|"task_snapshot_ref"| CIRC_SharedMainSessionClassifierChip_ValidateSharedMainSessionCl
        CIRC_SharedMainSessionClassifierChip_ValidateSharedMainSessionCl -->|"validated_main_session"| CIRC_SharedMainSessionClassifierChip_SharedMainSessionClassifier
        CIRC_SharedMainSessionClassifierChip_SharedMainSessionClassifier -->|"shared_main_session_bool"| CIRC_SharedMainSessionClassifierChip_OUT_shared_main_session_boo
    end
    subgraph CIRC_TaskAncestryWalkerChip["TaskAncestryWalkerChip (cold: SharedChipPolicyTable)"]
        CIRC_TaskAncestryWalkerChip_IN_task_map_and_start_id(["task_map_and_start_id"])
        CIRC_TaskAncestryWalkerChip_ValidateTaskAncestryWalkerChip["ValidateTaskAncestryWalkerChip [Pure]"]
        CIRC_TaskAncestryWalkerChip_TaskAncestryWalkerChip["TaskAncestryWalkerChip [Pure]"]
        CIRC_TaskAncestryWalkerChip_OUT_ancestor_walk_result(["ancestor_walk_result"])
        CIRC_TaskAncestryWalkerChip_IN_task_map_and_start_id -->|"task_map_and_start_id"| CIRC_TaskAncestryWalkerChip_ValidateTaskAncestryWalkerChip
        CIRC_TaskAncestryWalkerChip_ValidateTaskAncestryWalkerChip -->|"validated_ancestry_walk"| CIRC_TaskAncestryWalkerChip_TaskAncestryWalkerChip
        CIRC_TaskAncestryWalkerChip_TaskAncestryWalkerChip -->|"ancestor_walk_result"| CIRC_TaskAncestryWalkerChip_OUT_ancestor_walk_result
    end
    subgraph CIRC_ActorProjectAttributionChip["ActorProjectAttributionChip (cold: SharedChipPolicyTable)"]
        CIRC_ActorProjectAttributionChip_IN_actor_keys(["actor_keys"])
        CIRC_ActorProjectAttributionChip_ValidateActorProjectAttribution["ValidateActorProjectAttributionChip [Pure]"]
        CIRC_ActorProjectAttributionChip_ActorProjectAttributionChip["ActorProjectAttributionChip [Pure]"]
        CIRC_ActorProjectAttributionChip_OUT_attributed_project_id(["attributed_project_id"])
        CIRC_ActorProjectAttributionChip_IN_actor_keys -->|"actor_keys"| CIRC_ActorProjectAttributionChip_ValidateActorProjectAttribution
        CIRC_ActorProjectAttributionChip_ValidateActorProjectAttribution -->|"validated_actor_attribution"| CIRC_ActorProjectAttributionChip_ActorProjectAttributionChip
        CIRC_ActorProjectAttributionChip_ActorProjectAttributionChip -->|"attributed_project_id"| CIRC_ActorProjectAttributionChip_OUT_attributed_project_id
    end
    subgraph CIRC_S5ToolBatchBudgetAndFileChangeChip["S5ToolBatchBudgetAndFileChangeChip (cold: S5ToolBatchPolicyTable)"]
        CIRC_S5ToolBatchBudgetAndFileChangeChip_IN_tool_batch_and_edits(["tool_batch_and_edits"])
        CIRC_S5ToolBatchBudgetAndFileChangeChip_ValidateS5ToolBatchBudge["ValidateS5ToolBatchBudgetAndFileChangeChip [Pure]"]
        CIRC_S5ToolBatchBudgetAndFileChangeChip_S5ToolBatchBudgetAndFile["S5ToolBatchBudgetAndFileChangeChip [Pure]"]
        CIRC_S5ToolBatchBudgetAndFileChangeChip_OUT_budget_denials_and_b(["budget_denials_and_bound_changes"])
        CIRC_S5ToolBatchBudgetAndFileChangeChip_IN_tool_batch_and_edits -->|"tool_batch_and_edits"| CIRC_S5ToolBatchBudgetAndFileChangeChip_ValidateS5ToolBatchBudge
        CIRC_S5ToolBatchBudgetAndFileChangeChip_ValidateS5ToolBatchBudge -->|"validated_tool_batch"| CIRC_S5ToolBatchBudgetAndFileChangeChip_S5ToolBatchBudgetAndFile
        CIRC_S5ToolBatchBudgetAndFileChangeChip_S5ToolBatchBudgetAndFile -->|"budget_denials_and_bound_changes"| CIRC_S5ToolBatchBudgetAndFileChangeChip_OUT_budget_denials_and_b
    end
    subgraph CIRC_S4TimerWakeSettlementChip["S4TimerWakeSettlementChip (cold: S4WakePolicyTable)"]
        CIRC_S4TimerWakeSettlementChip_IN_timer_wake_request(["timer_wake_request"])
        CIRC_S4TimerWakeSettlementChip_ValidateS4TimerWakeSettlementChip["ValidateS4TimerWakeSettlementChip [Pure]"]
        CIRC_S4TimerWakeSettlementChip_S4TimerWakeSettlementChip["S4TimerWakeSettlementChip [Pure]"]
        CIRC_S4TimerWakeSettlementChip_OUT_timer_wake_settlement(["timer_wake_settlement"])
        CIRC_S4TimerWakeSettlementChip_IN_timer_wake_request -->|"timer_wake_request"| CIRC_S4TimerWakeSettlementChip_ValidateS4TimerWakeSettlementChip
        CIRC_S4TimerWakeSettlementChip_ValidateS4TimerWakeSettlementChip -->|"validated_timer_wake"| CIRC_S4TimerWakeSettlementChip_S4TimerWakeSettlementChip
        CIRC_S4TimerWakeSettlementChip_S4TimerWakeSettlementChip -->|"timer_wake_settlement"| CIRC_S4TimerWakeSettlementChip_OUT_timer_wake_settlement
    end
    subgraph CIRC_S4DependencyDependentsSelectorChip["S4DependencyDependentsSelectorChip (cold: S4WakePolicyTable)"]
        CIRC_S4DependencyDependentsSelectorChip_IN_completed_task_and_gr(["completed_task_and_graph"])
        CIRC_S4DependencyDependentsSelectorChip_ValidateS4DependencyDepe["ValidateS4DependencyDependentsSelectorChip [Pure]"]
        CIRC_S4DependencyDependentsSelectorChip_S4DependencyDependentsSe["S4DependencyDependentsSelectorChip [Pure]"]
        CIRC_S4DependencyDependentsSelectorChip_OUT_dependent_tasks(["dependent_tasks"])
        CIRC_S4DependencyDependentsSelectorChip_IN_completed_task_and_gr -->|"completed_task_and_graph"| CIRC_S4DependencyDependentsSelectorChip_ValidateS4DependencyDepe
        CIRC_S4DependencyDependentsSelectorChip_ValidateS4DependencyDepe -->|"validated_dependents"| CIRC_S4DependencyDependentsSelectorChip_S4DependencyDependentsSe
        CIRC_S4DependencyDependentsSelectorChip_S4DependencyDependentsSe -->|"dependent_tasks"| CIRC_S4DependencyDependentsSelectorChip_OUT_dependent_tasks
    end
    subgraph CIRC_SharedFsmTransitionChip["SharedFsmTransitionChip (cold: SharedFsmTransitionPolicy<S, Op, Ctx>)"]
        CIRC_SharedFsmTransitionChip_IN_fsm_transition_request(["fsm_transition_request"])
        CIRC_SharedFsmTransitionChip_ValidateSharedFsmTransitionChip["ValidateSharedFsmTransitionChip [Pure]"]
        CIRC_SharedFsmTransitionChip_SharedFsmTransitionChip["SharedFsmTransitionChip [Pure]"]
        CIRC_SharedFsmTransitionChip_OUT_fsm_next_state(["fsm_next_state"])
        CIRC_SharedFsmTransitionChip_IN_fsm_transition_request -->|"fsm_transition_request"| CIRC_SharedFsmTransitionChip_ValidateSharedFsmTransitionChip
        CIRC_SharedFsmTransitionChip_ValidateSharedFsmTransitionChip -->|"validated_fsm_transition"| CIRC_SharedFsmTransitionChip_SharedFsmTransitionChip
        CIRC_SharedFsmTransitionChip_SharedFsmTransitionChip -->|"fsm_next_state"| CIRC_SharedFsmTransitionChip_OUT_fsm_next_state
    end
    subgraph CIRC_SharedTimeWindowChip["SharedTimeWindowChip (cold: SharedTimeWindowPolicyTable)"]
        CIRC_SharedTimeWindowChip_IN_time_window_request(["time_window_request"])
        CIRC_SharedTimeWindowChip_ValidateSharedTimeWindowChip["ValidateSharedTimeWindowChip [Pure]"]
        CIRC_SharedTimeWindowChip_SharedTimeWindowChip["SharedTimeWindowChip [Pure]"]
        CIRC_SharedTimeWindowChip_OUT_time_window_outcome(["time_window_outcome"])
        CIRC_SharedTimeWindowChip_IN_time_window_request -->|"time_window_request"| CIRC_SharedTimeWindowChip_ValidateSharedTimeWindowChip
        CIRC_SharedTimeWindowChip_ValidateSharedTimeWindowChip -->|"validated_time_window"| CIRC_SharedTimeWindowChip_SharedTimeWindowChip
        CIRC_SharedTimeWindowChip_SharedTimeWindowChip -->|"time_window_outcome"| CIRC_SharedTimeWindowChip_OUT_time_window_outcome
    end
    subgraph CIRC_SharedActorRoleChip["SharedActorRoleChip (cold: SharedChipPolicyTable)"]
        CIRC_SharedActorRoleChip_IN_actor_role_request(["actor_role_request"])
        CIRC_SharedActorRoleChip_ValidateSharedActorRoleChip["ValidateSharedActorRoleChip [Pure]"]
        CIRC_SharedActorRoleChip_SharedActorRoleChip["SharedActorRoleChip [Pure]"]
        CIRC_SharedActorRoleChip_OUT_actor_role_identity(["actor_role_identity"])
        CIRC_SharedActorRoleChip_IN_actor_role_request -->|"actor_role_request"| CIRC_SharedActorRoleChip_ValidateSharedActorRoleChip
        CIRC_SharedActorRoleChip_ValidateSharedActorRoleChip -->|"validated_actor_role"| CIRC_SharedActorRoleChip_SharedActorRoleChip
        CIRC_SharedActorRoleChip_SharedActorRoleChip -->|"actor_role_identity"| CIRC_SharedActorRoleChip_OUT_actor_role_identity
    end
    subgraph CIRC_SharedTaskLifecycleChip["SharedTaskLifecycleChip (cold: TaskLifecyclePredicatePolicy)"]
        CIRC_SharedTaskLifecycleChip_IN_task_lifecycle_request(["task_lifecycle_request"])
        CIRC_SharedTaskLifecycleChip_ValidateSharedTaskLifecycleChip["ValidateSharedTaskLifecycleChip [Pure]"]
        CIRC_SharedTaskLifecycleChip_SharedTaskLifecycleChip["SharedTaskLifecycleChip [Pure]"]
        CIRC_SharedTaskLifecycleChip_OUT_task_lifecycle_flags(["task_lifecycle_flags"])
        CIRC_SharedTaskLifecycleChip_IN_task_lifecycle_request -->|"task_lifecycle_request"| CIRC_SharedTaskLifecycleChip_ValidateSharedTaskLifecycleChip
        CIRC_SharedTaskLifecycleChip_ValidateSharedTaskLifecycleChip -->|"validated_task_lifecycle"| CIRC_SharedTaskLifecycleChip_SharedTaskLifecycleChip
        CIRC_SharedTaskLifecycleChip_SharedTaskLifecycleChip -->|"task_lifecycle_flags"| CIRC_SharedTaskLifecycleChip_OUT_task_lifecycle_flags
    end
    subgraph CIRC_SharedProjectScopeChip["SharedProjectScopeChip (cold: SharedChipPolicyTable)"]
        CIRC_SharedProjectScopeChip_IN_project_scope_request(["project_scope_request"])
        CIRC_SharedProjectScopeChip_ValidateSharedProjectScopeChip["ValidateSharedProjectScopeChip [Pure]"]
        CIRC_SharedProjectScopeChip_SharedProjectScopeChip["SharedProjectScopeChip [Pure]"]
        CIRC_SharedProjectScopeChip_OUT_project_scope_outcome(["project_scope_outcome"])
        CIRC_SharedProjectScopeChip_IN_project_scope_request -->|"project_scope_request"| CIRC_SharedProjectScopeChip_ValidateSharedProjectScopeChip
        CIRC_SharedProjectScopeChip_ValidateSharedProjectScopeChip -->|"validated_project_scope"| CIRC_SharedProjectScopeChip_SharedProjectScopeChip
        CIRC_SharedProjectScopeChip_SharedProjectScopeChip -->|"project_scope_outcome"| CIRC_SharedProjectScopeChip_OUT_project_scope_outcome
    end
    subgraph CIRC_SharedReviewReceiptChip["SharedReviewReceiptChip (cold: SharedReviewReceiptPolicyTable)"]
        CIRC_SharedReviewReceiptChip_IN_review_receipt_request(["review_receipt_request"])
        CIRC_SharedReviewReceiptChip_ValidateSharedReviewReceiptChip["ValidateSharedReviewReceiptChip [Pure]"]
        CIRC_SharedReviewReceiptChip_SharedReviewReceiptChip["SharedReviewReceiptChip [Pure]"]
        CIRC_SharedReviewReceiptChip_OUT_review_receipt_outcome(["review_receipt_outcome"])
        CIRC_SharedReviewReceiptChip_IN_review_receipt_request -->|"review_receipt_request"| CIRC_SharedReviewReceiptChip_ValidateSharedReviewReceiptChip
        CIRC_SharedReviewReceiptChip_ValidateSharedReviewReceiptChip -->|"validated_review_receipt"| CIRC_SharedReviewReceiptChip_SharedReviewReceiptChip
        CIRC_SharedReviewReceiptChip_SharedReviewReceiptChip -->|"review_receipt_outcome"| CIRC_SharedReviewReceiptChip_OUT_review_receipt_outcome
    end
    subgraph CIRC_SharedTaskCardProjectionChip["SharedTaskCardProjectionChip (cold: SharedChipPolicyTable)"]
        CIRC_SharedTaskCardProjectionChip_IN_task_card_projection_reques(["task_card_projection_request"])
        CIRC_SharedTaskCardProjectionChip_ValidateSharedTaskCardProjecti["ValidateSharedTaskCardProjectionChip [Pure]"]
        CIRC_SharedTaskCardProjectionChip_SharedTaskCardProjectionChip["SharedTaskCardProjectionChip [Pure]"]
        CIRC_SharedTaskCardProjectionChip_OUT_task_card_summary(["task_card_summary"])
        CIRC_SharedTaskCardProjectionChip_IN_task_card_projection_reques -->|"task_card_projection_request"| CIRC_SharedTaskCardProjectionChip_ValidateSharedTaskCardProjecti
        CIRC_SharedTaskCardProjectionChip_ValidateSharedTaskCardProjecti -->|"validated_task_card_projection"| CIRC_SharedTaskCardProjectionChip_SharedTaskCardProjectionChip
        CIRC_SharedTaskCardProjectionChip_SharedTaskCardProjectionChip -->|"task_card_summary"| CIRC_SharedTaskCardProjectionChip_OUT_task_card_summary
    end
    subgraph CIRC_S10ProviderCongestionFeedback["S10ProviderCongestionFeedback (cold: S10ProviderCongestionPolicyTable)"]
        CIRC_S10ProviderCongestionFeedback_IN_provider_congestion_feedba(["provider_congestion_feedback_request"])
        CIRC_S10ProviderCongestionFeedback_ClassifyProviderCongestionSig["ClassifyProviderCongestionSignal [Pure]"]
        CIRC_S10ProviderCongestionFeedback_TransitionProviderCongestionA["TransitionProviderCongestionAndDelay [Pure]"]
        CIRC_S10ProviderCongestionFeedback_OUT_admitted_provider_congest(["admitted_provider_congestion_feedback"])
        CIRC_S10ProviderCongestionFeedback_IN_provider_congestion_feedba -->|"provider_congestion_feedback_request"| CIRC_S10ProviderCongestionFeedback_ClassifyProviderCongestionSig
        CIRC_S10ProviderCongestionFeedback_ClassifyProviderCongestionSig -->|"classified_provider_congestion_signal"| CIRC_S10ProviderCongestionFeedback_TransitionProviderCongestionA
        CIRC_S10ProviderCongestionFeedback_TransitionProviderCongestionA -->|"admitted_provider_congestion_feedback"| CIRC_S10ProviderCongestionFeedback_OUT_admitted_provider_congest
    end
    subgraph CIRC_S10ProviderFailover["S10ProviderFailover (cold: ProviderRoutingContext)"]
        CIRC_S10ProviderFailover_IN_provider_failover_request(["provider_failover_request"])
        CIRC_S10ProviderFailover_ValidateProviderFailoverScope["ValidateProviderFailoverScope [Pure]"]
        CIRC_S10ProviderFailover_AdjudicateProviderFailoverPlan["AdjudicateProviderFailoverPlan [Pure]"]
        CIRC_S10ProviderFailover_OUT_admitted_provider_failover(["admitted_provider_failover"])
        CIRC_S10ProviderFailover_IN_provider_failover_request -->|"provider_failover_request"| CIRC_S10ProviderFailover_ValidateProviderFailoverScope
        CIRC_S10ProviderFailover_ValidateProviderFailoverScope -->|"validated_provider_failover"| CIRC_S10ProviderFailover_AdjudicateProviderFailoverPlan
        CIRC_S10ProviderFailover_AdjudicateProviderFailoverPlan -->|"admitted_provider_failover"| CIRC_S10ProviderFailover_OUT_admitted_provider_failover
    end
    subgraph CIRC_S10ProviderSelect["S10ProviderSelect (cold: ProviderRoutingContext)"]
        CIRC_S10ProviderSelect_IN_provider_select_request(["provider_select_request"])
        CIRC_S10ProviderSelect_ValidateProviderSelectInput["ValidateProviderSelectInput [Pure]"]
        CIRC_S10ProviderSelect_ResolveProviderEndpointPlan["ResolveProviderEndpointPlan [Pure]"]
        CIRC_S10ProviderSelect_OUT_admitted_provider_select(["admitted_provider_select"])
        CIRC_S10ProviderSelect_IN_provider_select_request -->|"provider_select_request"| CIRC_S10ProviderSelect_ValidateProviderSelectInput
        CIRC_S10ProviderSelect_ValidateProviderSelectInput -->|"validated_provider_select"| CIRC_S10ProviderSelect_ResolveProviderEndpointPlan
        CIRC_S10ProviderSelect_ResolveProviderEndpointPlan -->|"admitted_provider_select"| CIRC_S10ProviderSelect_OUT_admitted_provider_select
    end
    subgraph CIRC_S11ProjectBoard["S11ProjectBoard (cold: ProjectCenterReadContext)"]
        CIRC_S11ProjectBoard_IN_project_board_request(["project_board_request"])
        CIRC_S11ProjectBoard_IndexProjectBoardScope["IndexProjectBoardScope [Pure]"]
        CIRC_S11ProjectBoard_AdjudicateProjectBoard["AdjudicateProjectBoard [Pure]"]
        CIRC_S11ProjectBoard_OUT_admitted_project_board(["admitted_project_board"])
        CIRC_S11ProjectBoard_IN_project_board_request -->|"project_board_request"| CIRC_S11ProjectBoard_IndexProjectBoardScope
        CIRC_S11ProjectBoard_IndexProjectBoardScope -->|"indexed_board_scope"| CIRC_S11ProjectBoard_AdjudicateProjectBoard
        CIRC_S11ProjectBoard_AdjudicateProjectBoard -->|"admitted_project_board"| CIRC_S11ProjectBoard_OUT_admitted_project_board
    end
    subgraph CIRC_S11ExecutionGraph["S11ExecutionGraph (cold: ProjectCenterReadContext)"]
        CIRC_S11ExecutionGraph_IN_project_execution_graph_request(["project_execution_graph_request"])
        CIRC_S11ExecutionGraph_SynthesizeDecompositionAndDepEdges["SynthesizeDecompositionAndDepEdges [Pure]"]
        CIRC_S11ExecutionGraph_ComputeCriticalPathAndAuditOverlay["ComputeCriticalPathAndAuditOverlay [Pure]"]
        CIRC_S11ExecutionGraph_OUT_admitted_project_execution_graph(["admitted_project_execution_graph"])
        CIRC_S11ExecutionGraph_IN_project_execution_graph_request -->|"project_execution_graph_request"| CIRC_S11ExecutionGraph_SynthesizeDecompositionAndDepEdges
        CIRC_S11ExecutionGraph_SynthesizeDecompositionAndDepEdges -->|"synthesized_execution_topology"| CIRC_S11ExecutionGraph_ComputeCriticalPathAndAuditOverlay
        CIRC_S11ExecutionGraph_ComputeCriticalPathAndAuditOverlay -->|"admitted_project_execution_graph"| CIRC_S11ExecutionGraph_OUT_admitted_project_execution_graph
    end
    subgraph CIRC_S11MemberDualStatus["S11MemberDualStatus (cold: ProjectCenterReadContext)"]
        CIRC_S11MemberDualStatus_IN_project_member_status_request(["project_member_status_request"])
        CIRC_S11MemberDualStatus_AggregateManagementMemberLoad["AggregateManagementMemberLoad [Pure]"]
        CIRC_S11MemberDualStatus_RankExecutionMemberDualStatus["RankExecutionMemberDualStatus [Pure]"]
        CIRC_S11MemberDualStatus_OUT_admitted_project_members(["admitted_project_members"])
        CIRC_S11MemberDualStatus_IN_project_member_status_request -->|"project_member_status_request"| CIRC_S11MemberDualStatus_AggregateManagementMemberLoad
        CIRC_S11MemberDualStatus_AggregateManagementMemberLoad -->|"management_member_projection"| CIRC_S11MemberDualStatus_RankExecutionMemberDualStatus
        CIRC_S11MemberDualStatus_RankExecutionMemberDualStatus -->|"admitted_project_members"| CIRC_S11MemberDualStatus_OUT_admitted_project_members
    end
    subgraph CIRC_S11ProjectOverview["S11ProjectOverview (cold: ProjectCenterReadContext)"]
        CIRC_S11ProjectOverview_IN_project_overview_request(["project_overview_request"])
        CIRC_S11ProjectOverview_IndexProjectTaskTopology["IndexProjectTaskTopology [Pure]"]
        CIRC_S11ProjectOverview_AdjudicateOverviewAndDeliverables["AdjudicateOverviewAndDeliverables [Pure]"]
        CIRC_S11ProjectOverview_OUT_admitted_project_overview(["admitted_project_overview"])
        CIRC_S11ProjectOverview_IN_project_overview_request -->|"project_overview_request"| CIRC_S11ProjectOverview_IndexProjectTaskTopology
        CIRC_S11ProjectOverview_IndexProjectTaskTopology -->|"indexed_overview_scope"| CIRC_S11ProjectOverview_AdjudicateOverviewAndDeliverables
        CIRC_S11ProjectOverview_AdjudicateOverviewAndDeliverables -->|"admitted_project_overview"| CIRC_S11ProjectOverview_OUT_admitted_project_overview
    end
    subgraph CIRC_S11UpstreamDepReadinessPlan["S11UpstreamDepReadinessPlan (cold: UpstreamDepReadinessContext<'a>)"]
        CIRC_S11UpstreamDepReadinessPlan_IN_upstream_dep_readiness_reque(["upstream_dep_readiness_request"])
        CIRC_S11UpstreamDepReadinessPlan_EvaluateUpstreamDependencyEdges["EvaluateUpstreamDependencyEdges [Pure]"]
        CIRC_S11UpstreamDepReadinessPlan_SynthesizeDeadProducerRecovery["SynthesizeDeadProducerRecovery [Pure]"]
        CIRC_S11UpstreamDepReadinessPlan_OUT_evaluated_task_upstream_dep(["evaluated_task_upstream_deps"])
        CIRC_S11UpstreamDepReadinessPlan_IN_upstream_dep_readiness_reque -->|"upstream_dep_readiness_request"| CIRC_S11UpstreamDepReadinessPlan_EvaluateUpstreamDependencyEdges
        CIRC_S11UpstreamDepReadinessPlan_EvaluateUpstreamDependencyEdges -->|"raw_evaluated_upstream_edges"| CIRC_S11UpstreamDepReadinessPlan_SynthesizeDeadProducerRecovery
        CIRC_S11UpstreamDepReadinessPlan_SynthesizeDeadProducerRecovery -->|"evaluated_task_upstream_deps"| CIRC_S11UpstreamDepReadinessPlan_OUT_evaluated_task_upstream_dep
    end
    subgraph CIRC_S11GraphSemanticAbstractionPlan["S11GraphSemanticAbstractionPlan (cold: GraphSemanticAbstractionContext<'a>)"]
        CIRC_S11GraphSemanticAbstractionPlan_IN_graph_semantic_abstracti(["graph_semantic_abstraction_request"])
        CIRC_S11GraphSemanticAbstractionPlan_ExtractSemanticTitleAndReco["ExtractSemanticTitleAndRecordBadges [Pure]"]
        CIRC_S11GraphSemanticAbstractionPlan_SynthesizeOneLineNodeSemant["SynthesizeOneLineNodeSemanticSummary [Pure]"]
        CIRC_S11GraphSemanticAbstractionPlan_OUT_graph_semantic_abstract(["graph_semantic_abstraction_output"])
        CIRC_S11GraphSemanticAbstractionPlan_IN_graph_semantic_abstracti -->|"graph_semantic_abstraction_request"| CIRC_S11GraphSemanticAbstractionPlan_ExtractSemanticTitleAndReco
        CIRC_S11GraphSemanticAbstractionPlan_ExtractSemanticTitleAndReco -->|"extracted_title_and_badges"| CIRC_S11GraphSemanticAbstractionPlan_SynthesizeOneLineNodeSemant
        CIRC_S11GraphSemanticAbstractionPlan_SynthesizeOneLineNodeSemant -->|"graph_semantic_abstraction_output"| CIRC_S11GraphSemanticAbstractionPlan_OUT_graph_semantic_abstract
    end
    subgraph CIRC_S11GraphCriticalPathPlan["S11GraphCriticalPathPlan (cold: GraphCriticalPathContext<'a>)"]
        CIRC_S11GraphCriticalPathPlan_IN_graph_critical_path_request(["graph_critical_path_request"])
        CIRC_S11GraphCriticalPathPlan_L0DagCascade["L0DagCascade [Pure]"]
        CIRC_S11GraphCriticalPathPlan_RelaxLongestWeightedCriticalPath["RelaxLongestWeightedCriticalPath [Pure]"]
        CIRC_S11GraphCriticalPathPlan_OUT_graph_critical_path_result(["graph_critical_path_result"])
        CIRC_S11GraphCriticalPathPlan_IN_graph_critical_path_request -->|"graph_critical_path_request"| CIRC_S11GraphCriticalPathPlan_L0DagCascade
        CIRC_S11GraphCriticalPathPlan_L0DagCascade -->|"topological_cycle_safe_order"| CIRC_S11GraphCriticalPathPlan_RelaxLongestWeightedCriticalPath
        CIRC_S11GraphCriticalPathPlan_RelaxLongestWeightedCriticalPath -->|"graph_critical_path_result"| CIRC_S11GraphCriticalPathPlan_OUT_graph_critical_path_result
    end
    subgraph CIRC_S11BoardProjection["S11BoardProjection (cold: BoardProjectionContext)"]
        CIRC_S11BoardProjection_IN_board_projection_request(["board_projection_request"])
        CIRC_S11BoardProjection_L0ScopeGuard["L0ScopeGuard [Pure]"]
        CIRC_S11BoardProjection_EvaluateBoardProjection["EvaluateBoardProjection [Pure]"]
        CIRC_S11BoardProjection_OUT_admitted_board_projection(["admitted_board_projection"])
        CIRC_S11BoardProjection_IN_board_projection_request -->|"board_projection_request"| CIRC_S11BoardProjection_L0ScopeGuard
        CIRC_S11BoardProjection_L0ScopeGuard -->|"validated_board_projection_scope"| CIRC_S11BoardProjection_EvaluateBoardProjection
        CIRC_S11BoardProjection_EvaluateBoardProjection -->|"admitted_board_projection"| CIRC_S11BoardProjection_OUT_admitted_board_projection
    end
    subgraph CIRC_S11BugViewProjection["S11BugViewProjection (cold: BugViewProjectionContext)"]
        CIRC_S11BugViewProjection_IN_bug_view_projection_request(["bug_view_projection_request"])
        CIRC_S11BugViewProjection_L0ScopeGuard["L0ScopeGuard [Pure]"]
        CIRC_S11BugViewProjection_EvaluateBugViewProjection["EvaluateBugViewProjection [Pure]"]
        CIRC_S11BugViewProjection_OUT_admitted_bug_view_projection(["admitted_bug_view_projection"])
        CIRC_S11BugViewProjection_IN_bug_view_projection_request -->|"bug_view_projection_request"| CIRC_S11BugViewProjection_L0ScopeGuard
        CIRC_S11BugViewProjection_L0ScopeGuard -->|"validated_bug_view_inputs"| CIRC_S11BugViewProjection_EvaluateBugViewProjection
        CIRC_S11BugViewProjection_EvaluateBugViewProjection -->|"admitted_bug_view_projection"| CIRC_S11BugViewProjection_OUT_admitted_bug_view_projection
    end
    subgraph CIRC_S11DeadUpstreamAuditProjection["S11DeadUpstreamAuditProjection (cold: DeadUpstreamAuditProjectionContext<'a>)"]
        CIRC_S11DeadUpstreamAuditProjection_IN_dead_upstream_audit_proje(["dead_upstream_audit_projection_request"])
        CIRC_S11DeadUpstreamAuditProjection_L0FilterProjection["L0FilterProjection [Pure]"]
        CIRC_S11DeadUpstreamAuditProjection_ProjectDeadUpstreamAuditPhas["ProjectDeadUpstreamAuditPhases [Pure]"]
        CIRC_S11DeadUpstreamAuditProjection_OUT_dead_upstream_graph_audi(["dead_upstream_graph_audit_view"])
        CIRC_S11DeadUpstreamAuditProjection_IN_dead_upstream_audit_proje -->|"dead_upstream_audit_projection_request"| CIRC_S11DeadUpstreamAuditProjection_L0FilterProjection
        CIRC_S11DeadUpstreamAuditProjection_L0FilterProjection -->|"selected_dead_upstream_audits"| CIRC_S11DeadUpstreamAuditProjection_ProjectDeadUpstreamAuditPhas
        CIRC_S11DeadUpstreamAuditProjection_ProjectDeadUpstreamAuditPhas -->|"dead_upstream_graph_audit_view"| CIRC_S11DeadUpstreamAuditProjection_OUT_dead_upstream_graph_audi
    end
    subgraph CIRC_S11CallChainStallAndLiveStatsPlan["S11CallChainStallAndLiveStatsPlan (cold: CallChainStallPlanContext<'a>)"]
        CIRC_S11CallChainStallAndLiveStatsPlan_IN_callchain_stall_plan_r(["callchain_stall_plan_request"])
        CIRC_S11CallChainStallAndLiveStatsPlan_ResolveTaskLiveStatsAndOw["ResolveTaskLiveStatsAndOwnActivity [Pure]"]
        CIRC_S11CallChainStallAndLiveStatsPlan_DiagnoseSubtreeCallChainS["DiagnoseSubtreeCallChainStall [Pure]"]
        CIRC_S11CallChainStallAndLiveStatsPlan_OUT_callchain_stall_and_s(["callchain_stall_and_stats_output"])
        CIRC_S11CallChainStallAndLiveStatsPlan_IN_callchain_stall_plan_r -->|"callchain_stall_plan_request"| CIRC_S11CallChainStallAndLiveStatsPlan_ResolveTaskLiveStatsAndOw
        CIRC_S11CallChainStallAndLiveStatsPlan_ResolveTaskLiveStatsAndOw -->|"resolved_own_activity_and_stats"| CIRC_S11CallChainStallAndLiveStatsPlan_DiagnoseSubtreeCallChainS
        CIRC_S11CallChainStallAndLiveStatsPlan_DiagnoseSubtreeCallChainS -->|"callchain_stall_and_stats_output"| CIRC_S11CallChainStallAndLiveStatsPlan_OUT_callchain_stall_and_s
    end
    subgraph CIRC_S11ChatJournalFoldAndDedupePlan["S11ChatJournalFoldAndDedupePlan (cold: ChatJournalFoldPlanContext<'a>)"]
        CIRC_S11ChatJournalFoldAndDedupePlan_IN_chat_journal_fold_plan_r(["chat_journal_fold_plan_request"])
        CIRC_S11ChatJournalFoldAndDedupePlan_ScanChatBoundariesAndRollba["ScanChatBoundariesAndRollbacks [Pure]"]
        CIRC_S11ChatJournalFoldAndDedupePlan_FoldEffectiveWindowAndFinge["FoldEffectiveWindowAndFingerprint [Pure]"]
        CIRC_S11ChatJournalFoldAndDedupePlan_OUT_folded_chat_snapshot(["folded_chat_snapshot"])
        CIRC_S11ChatJournalFoldAndDedupePlan_IN_chat_journal_fold_plan_r -->|"chat_journal_fold_plan_request"| CIRC_S11ChatJournalFoldAndDedupePlan_ScanChatBoundariesAndRollba
        CIRC_S11ChatJournalFoldAndDedupePlan_ScanChatBoundariesAndRollba -->|"scanned_chat_boundaries"| CIRC_S11ChatJournalFoldAndDedupePlan_FoldEffectiveWindowAndFinge
        CIRC_S11ChatJournalFoldAndDedupePlan_FoldEffectiveWindowAndFinge -->|"folded_chat_snapshot"| CIRC_S11ChatJournalFoldAndDedupePlan_OUT_folded_chat_snapshot
    end
    subgraph CIRC_S11SessionRollbackAndRerunPlan["S11SessionRollbackAndRerunPlan (cold: SessionRollbackPlanContext<'a>)"]
        CIRC_S11SessionRollbackAndRerunPlan_IN_session_rollback_plan_req(["session_rollback_plan_request"])
        CIRC_S11SessionRollbackAndRerunPlan_ValidateRollbackTargetAndInh["ValidateRollbackTargetAndInheritance [Pure]"]
        CIRC_S11SessionRollbackAndRerunPlan_ClassifyRollbackArchiveAndRe["ClassifyRollbackArchiveAndRewindTargets [Pure]"]
        CIRC_S11SessionRollbackAndRerunPlan_OUT_session_rollback_executi(["session_rollback_execution_plan"])
        CIRC_S11SessionRollbackAndRerunPlan_IN_session_rollback_plan_req -->|"session_rollback_plan_request"| CIRC_S11SessionRollbackAndRerunPlan_ValidateRollbackTargetAndInh
        CIRC_S11SessionRollbackAndRerunPlan_ValidateRollbackTargetAndInh -->|"validated_rollback_target"| CIRC_S11SessionRollbackAndRerunPlan_ClassifyRollbackArchiveAndRe
        CIRC_S11SessionRollbackAndRerunPlan_ClassifyRollbackArchiveAndRe -->|"session_rollback_execution_plan"| CIRC_S11SessionRollbackAndRerunPlan_OUT_session_rollback_executi
    end
    subgraph CIRC_S11LiveToolStepPlan["S11LiveToolStepPlan (cold: LiveToolStepPlanContext<'a>)"]
        CIRC_S11LiveToolStepPlan_IN_tool_step_request(["tool_step_request"])
        CIRC_S11LiveToolStepPlan_ClassifyLiveToolFamily["ClassifyLiveToolFamily [Pure]"]
        CIRC_S11LiveToolStepPlan_BuildStructuredLiveToolStep["BuildStructuredLiveToolStep [Pure]"]
        CIRC_S11LiveToolStepPlan_OUT_live_tool_step_output(["live_tool_step_output"])
        CIRC_S11LiveToolStepPlan_IN_tool_step_request -->|"tool_step_request"| CIRC_S11LiveToolStepPlan_ClassifyLiveToolFamily
        CIRC_S11LiveToolStepPlan_ClassifyLiveToolFamily -->|"classified_tool_step_spec"| CIRC_S11LiveToolStepPlan_BuildStructuredLiveToolStep
        CIRC_S11LiveToolStepPlan_BuildStructuredLiveToolStep -->|"live_tool_step_output"| CIRC_S11LiveToolStepPlan_OUT_live_tool_step_output
    end
    subgraph CIRC_S11SubagentMilestonePlan["S11SubagentMilestonePlan (cold: SubagentMilestonePlanContext<'a>)"]
        CIRC_S11SubagentMilestonePlan_IN_milestone_request(["milestone_request"])
        CIRC_S11SubagentMilestonePlan_ResolveSubagentMilestoneState["ResolveSubagentMilestoneState [Pure]"]
        CIRC_S11SubagentMilestonePlan_AssembleMilestoneSummaryAndHandoff["AssembleMilestoneSummaryAndHandoff [Pure]"]
        CIRC_S11SubagentMilestonePlan_OUT_milestone_projection(["milestone_projection"])
        CIRC_S11SubagentMilestonePlan_IN_milestone_request -->|"milestone_request"| CIRC_S11SubagentMilestonePlan_ResolveSubagentMilestoneState
        CIRC_S11SubagentMilestonePlan_ResolveSubagentMilestoneState -->|"resolved_milestone_state"| CIRC_S11SubagentMilestonePlan_AssembleMilestoneSummaryAndHandoff
        CIRC_S11SubagentMilestonePlan_AssembleMilestoneSummaryAndHandoff -->|"milestone_projection"| CIRC_S11SubagentMilestonePlan_OUT_milestone_projection
    end
    subgraph CIRC_S1PolicyGovernance["S1PolicyGovernance (cold: S1PolicyGovernanceTable)"]
        CIRC_S1PolicyGovernance_IN_policy_mutation_request(["policy_mutation_request"])
        CIRC_S1PolicyGovernance_ValidateScope["ValidateScope [Pure]"]
        CIRC_S1PolicyGovernance_AdjudicatePolicyAuthority["AdjudicatePolicyAuthority [Pure]"]
        CIRC_S1PolicyGovernance_BuildPolicyAction["BuildPolicyAction [Pure]"]
        CIRC_S1PolicyGovernance_OUT_authorized_policy_plan(["authorized_policy_plan"])
        CIRC_S1PolicyGovernance_IN_policy_mutation_request -->|"policy_mutation_request"| CIRC_S1PolicyGovernance_ValidateScope
        CIRC_S1PolicyGovernance_ValidateScope -->|"validated_policy_scope"| CIRC_S1PolicyGovernance_AdjudicatePolicyAuthority
        CIRC_S1PolicyGovernance_AdjudicatePolicyAuthority -->|"authorized_policy_scope"| CIRC_S1PolicyGovernance_BuildPolicyAction
        CIRC_S1PolicyGovernance_BuildPolicyAction -->|"authorized_policy_plan"| CIRC_S1PolicyGovernance_OUT_authorized_policy_plan
    end
    subgraph CIRC_S1WorkspaceCreate["S1WorkspaceCreate (cold: S1WorkspaceCreatePolicyTable)"]
        CIRC_S1WorkspaceCreate_IN_workspace_create_request(["workspace_create_request"])
        CIRC_S1WorkspaceCreate_AuthorizeWorkspaceRole["AuthorizeWorkspaceRole [Pure]"]
        CIRC_S1WorkspaceCreate_ValidateWorkspacePathSpec["ValidateWorkspacePathSpec [Pure]"]
        CIRC_S1WorkspaceCreate_OUT_admitted_workspace_create(["admitted_workspace_create"])
        CIRC_S1WorkspaceCreate_IN_workspace_create_request -->|"workspace_create_request"| CIRC_S1WorkspaceCreate_AuthorizeWorkspaceRole
        CIRC_S1WorkspaceCreate_AuthorizeWorkspaceRole -->|"validated_workspace_role"| CIRC_S1WorkspaceCreate_ValidateWorkspacePathSpec
        CIRC_S1WorkspaceCreate_ValidateWorkspacePathSpec -->|"admitted_workspace_create"| CIRC_S1WorkspaceCreate_OUT_admitted_workspace_create
    end
    subgraph CIRC_S2BugCreate["S2BugCreate (cold: S2BugCreatePolicyTable)"]
        CIRC_S2BugCreate_IN_bug_create_request(["bug_create_request"])
        CIRC_S2BugCreate_ValidateBugCreateScope["ValidateBugCreateScope [Pure]"]
        CIRC_S2BugCreate_NormalizeBugCreate["NormalizeBugCreate [Pure]"]
        CIRC_S2BugCreate_OUT_admitted_bug_create(["admitted_bug_create"])
        CIRC_S2BugCreate_IN_bug_create_request -->|"bug_create_request"| CIRC_S2BugCreate_ValidateBugCreateScope
        CIRC_S2BugCreate_ValidateBugCreateScope -->|"validated_bug_create"| CIRC_S2BugCreate_NormalizeBugCreate
        CIRC_S2BugCreate_NormalizeBugCreate -->|"admitted_bug_create"| CIRC_S2BugCreate_OUT_admitted_bug_create
    end
    subgraph CIRC_S2BugTransition["S2BugTransition (cold: S2BugPolicyTable)"]
        CIRC_S2BugTransition_IN_bug_transition_request(["bug_transition_request"])
        CIRC_S2BugTransition_L0FsmGuard["L0FsmGuard [Pure]"]
        CIRC_S2BugTransition_EvaluateBugFsmTransition["EvaluateBugFsmTransition [Pure]"]
        CIRC_S2BugTransition_OUT_admitted_bug_transition(["admitted_bug_transition"])
        CIRC_S2BugTransition_IN_bug_transition_request -->|"bug_transition_request"| CIRC_S2BugTransition_L0FsmGuard
        CIRC_S2BugTransition_L0FsmGuard -->|"bug_close_checked"| CIRC_S2BugTransition_EvaluateBugFsmTransition
        CIRC_S2BugTransition_EvaluateBugFsmTransition -->|"admitted_bug_transition"| CIRC_S2BugTransition_OUT_admitted_bug_transition
    end
    subgraph CIRC_S2BugDispatch["S2BugDispatch (cold: S2BugPolicyTable)"]
        CIRC_S2BugDispatch_IN_bug_dispatch_request(["bug_dispatch_request"])
        CIRC_S2BugDispatch_CheckBugDispatchEnabled["CheckBugDispatchEnabled [Pure]"]
        CIRC_S2BugDispatch_AdmitBugDispatchKind["AdmitBugDispatchKind [Pure]"]
        CIRC_S2BugDispatch_AdjudicateBugDispatchReuse["AdjudicateBugDispatchReuse [Pure]"]
        CIRC_S2BugDispatch_OUT_admitted_bug_dispatch(["admitted_bug_dispatch"])
        CIRC_S2BugDispatch_IN_bug_dispatch_request -->|"bug_dispatch_request"| CIRC_S2BugDispatch_CheckBugDispatchEnabled
        CIRC_S2BugDispatch_CheckBugDispatchEnabled -->|"dispatchable_bug"| CIRC_S2BugDispatch_AdmitBugDispatchKind
        CIRC_S2BugDispatch_AdmitBugDispatchKind -->|"bug_dispatch_kind_admitted"| CIRC_S2BugDispatch_AdjudicateBugDispatchReuse
        CIRC_S2BugDispatch_AdjudicateBugDispatchReuse -->|"admitted_bug_dispatch"| CIRC_S2BugDispatch_OUT_admitted_bug_dispatch
    end
    subgraph CIRC_S2BugAutoDispatchPlan["S2BugAutoDispatchPlan (cold: BugAutoDispatchContext<'a>)"]
        CIRC_S2BugAutoDispatchPlan_IN_bug_auto_dispatch_plan_request(["bug_auto_dispatch_plan_request"])
        CIRC_S2BugAutoDispatchPlan_EvaluateAutoDispatchGates["EvaluateAutoDispatchGates [Pure]"]
        CIRC_S2BugAutoDispatchPlan_SelectAutoDispatchCandidates["SelectAutoDispatchCandidates [Pure]"]
        CIRC_S2BugAutoDispatchPlan_OUT_admitted_bug_auto_dispatch_plan(["admitted_bug_auto_dispatch_plan"])
        CIRC_S2BugAutoDispatchPlan_IN_bug_auto_dispatch_plan_request -->|"bug_auto_dispatch_plan_request"| CIRC_S2BugAutoDispatchPlan_EvaluateAutoDispatchGates
        CIRC_S2BugAutoDispatchPlan_EvaluateAutoDispatchGates -->|"evaluated_auto_dispatch_gates"| CIRC_S2BugAutoDispatchPlan_SelectAutoDispatchCandidates
        CIRC_S2BugAutoDispatchPlan_SelectAutoDispatchCandidates -->|"admitted_bug_auto_dispatch_plan"| CIRC_S2BugAutoDispatchPlan_OUT_admitted_bug_auto_dispatch_plan
    end
    subgraph CIRC_S2AuditTaskPlan["S2AuditTaskPlan (cold: AuditTaskPlanContext<'a>)"]
        CIRC_S2AuditTaskPlan_IN_audit_task_plan_request(["audit_task_plan_request"])
        CIRC_S2AuditTaskPlan_ValidateAuditPlanTarget["ValidateAuditPlanTarget [Pure]"]
        CIRC_S2AuditTaskPlan_SynthesizeAuditTaskCreateInput["SynthesizeAuditTaskCreateInput [Pure]"]
        CIRC_S2AuditTaskPlan_OUT_admitted_audit_task_plan(["admitted_audit_task_plan"])
        CIRC_S2AuditTaskPlan_IN_audit_task_plan_request -->|"audit_task_plan_request"| CIRC_S2AuditTaskPlan_ValidateAuditPlanTarget
        CIRC_S2AuditTaskPlan_ValidateAuditPlanTarget -->|"validated_audit_plan_target"| CIRC_S2AuditTaskPlan_SynthesizeAuditTaskCreateInput
        CIRC_S2AuditTaskPlan_SynthesizeAuditTaskCreateInput -->|"admitted_audit_task_plan"| CIRC_S2AuditTaskPlan_OUT_admitted_audit_task_plan
    end
    subgraph CIRC_S3RemoteTicketRecoveryPlan["S3RemoteTicketRecoveryPlan (cold: RemoteTicketRecoveryContext<'a>)"]
        CIRC_S3RemoteTicketRecoveryPlan_IN_remote_ticket_recovery_reques(["remote_ticket_recovery_request"])
        CIRC_S3RemoteTicketRecoveryPlan_ClassifyRecoverableInboundDirect["ClassifyRecoverableInboundDirection [Pure]"]
        CIRC_S3RemoteTicketRecoveryPlan_ResolveLocalTicketReturnPayload["ResolveLocalTicketReturnPayload [Pure]"]
        CIRC_S3RemoteTicketRecoveryPlan_OUT_remote_ticket_recovery_plan(["remote_ticket_recovery_plan"])
        CIRC_S3RemoteTicketRecoveryPlan_IN_remote_ticket_recovery_reques -->|"remote_ticket_recovery_request"| CIRC_S3RemoteTicketRecoveryPlan_ClassifyRecoverableInboundDirect
        CIRC_S3RemoteTicketRecoveryPlan_ClassifyRecoverableInboundDirect -->|"classified_recovery_direction"| CIRC_S3RemoteTicketRecoveryPlan_ResolveLocalTicketReturnPayload
        CIRC_S3RemoteTicketRecoveryPlan_ResolveLocalTicketReturnPayload -->|"remote_ticket_recovery_plan"| CIRC_S3RemoteTicketRecoveryPlan_OUT_remote_ticket_recovery_plan
    end
    subgraph CIRC_S3IncomingTicketReportSettlementPlan["S3IncomingTicketReportSettlementPlan (cold: IncomingTicketReportContext<'a>)"]
        CIRC_S3IncomingTicketReportSettlementPlan_IN_incoming_ticket_rep(["incoming_ticket_report_request"])
        CIRC_S3IncomingTicketReportSettlementPlan_ValidateOriginAndPrevi["ValidateOriginAndPreviewReportFsm [Pure]"]
        CIRC_S3IncomingTicketReportSettlementPlan_AdjudicatePreEvidenceT["AdjudicatePreEvidenceTicketAndOriginTask [Pure]"]
        CIRC_S3IncomingTicketReportSettlementPlan_SynthesizeCeoReportNot["SynthesizeCeoReportNotificationPlan [Pure]"]
        CIRC_S3IncomingTicketReportSettlementPlan_OUT_incoming_ticket_re(["incoming_ticket_report_plan"])
        CIRC_S3IncomingTicketReportSettlementPlan_IN_incoming_ticket_rep -->|"incoming_ticket_report_request"| CIRC_S3IncomingTicketReportSettlementPlan_ValidateOriginAndPrevi
        CIRC_S3IncomingTicketReportSettlementPlan_ValidateOriginAndPrevi -->|"previewed_report_fsm"| CIRC_S3IncomingTicketReportSettlementPlan_AdjudicatePreEvidenceT
        CIRC_S3IncomingTicketReportSettlementPlan_AdjudicatePreEvidenceT -->|"pre_evidence_adjudicated_report"| CIRC_S3IncomingTicketReportSettlementPlan_SynthesizeCeoReportNot
        CIRC_S3IncomingTicketReportSettlementPlan_SynthesizeCeoReportNot -->|"incoming_ticket_report_plan"| CIRC_S3IncomingTicketReportSettlementPlan_OUT_incoming_ticket_re
    end
    subgraph CIRC_S9ProviderErrorIntakePlan["S9ProviderErrorIntakePlan (cold: ProviderErrorIntakeContext<'a>)"]
        CIRC_S9ProviderErrorIntakePlan_IN_provider_error_intake_request(["provider_error_intake_request"])
        CIRC_S9ProviderErrorIntakePlan_L0IdempotencyGate["L0IdempotencyGate [Pure]"]
        CIRC_S9ProviderErrorIntakePlan_SynthesizeCeoProviderRepairDirect["SynthesizeCeoProviderRepairDirective [Pure]"]
        CIRC_S9ProviderErrorIntakePlan_OUT_provider_error_intake_plan(["provider_error_intake_plan"])
        CIRC_S9ProviderErrorIntakePlan_IN_provider_error_intake_request -->|"provider_error_intake_request"| CIRC_S9ProviderErrorIntakePlan_L0IdempotencyGate
        CIRC_S9ProviderErrorIntakePlan_L0IdempotencyGate -->|"deduped_provider_error"| CIRC_S9ProviderErrorIntakePlan_SynthesizeCeoProviderRepairDirect
        CIRC_S9ProviderErrorIntakePlan_SynthesizeCeoProviderRepairDirect -->|"provider_error_intake_plan"| CIRC_S9ProviderErrorIntakePlan_OUT_provider_error_intake_plan
    end
    subgraph CIRC_S3TicketCreateAdmission["S3TicketCreateAdmission (cold: S3TicketCreatePolicyTable)"]
        CIRC_S3TicketCreateAdmission_IN_ticket_dispatch_request(["ticket_dispatch_request"])
        CIRC_S3TicketCreateAdmission_ValidateCrossProjectScope["ValidateCrossProjectScope [Pure]"]
        CIRC_S3TicketCreateAdmission_AdjudicateDispatchKindAndArchive["AdjudicateDispatchKindAndArchive [Pure]"]
        CIRC_S3TicketCreateAdmission_OUT_admitted_ticket_dispatch(["admitted_ticket_dispatch"])
        CIRC_S3TicketCreateAdmission_IN_ticket_dispatch_request -->|"ticket_dispatch_request"| CIRC_S3TicketCreateAdmission_ValidateCrossProjectScope
        CIRC_S3TicketCreateAdmission_ValidateCrossProjectScope -->|"validated_ticket_scope"| CIRC_S3TicketCreateAdmission_AdjudicateDispatchKindAndArchive
        CIRC_S3TicketCreateAdmission_AdjudicateDispatchKindAndArchive -->|"admitted_ticket_dispatch"| CIRC_S3TicketCreateAdmission_OUT_admitted_ticket_dispatch
    end
    subgraph CIRC_S3TicketDispatch["S3TicketDispatch (cold: TicketDelegationContext)"]
        CIRC_S3TicketDispatch_IN_ticket_dispatch_request(["ticket_dispatch_request"])
        CIRC_S3TicketDispatch_AdmitTicketCreate["AdmitTicketCreate [Pure]"]
        CIRC_S3TicketDispatch_AdjudicateDelegationReuse["AdjudicateDelegationReuse [Pure]"]
        CIRC_S3TicketDispatch_OUT_admitted_ticket_dispatch_plan(["admitted_ticket_dispatch_plan"])
        CIRC_S3TicketDispatch_IN_ticket_dispatch_request -->|"ticket_dispatch_request"| CIRC_S3TicketDispatch_AdmitTicketCreate
        CIRC_S3TicketDispatch_AdmitTicketCreate -->|"admitted_ticket_dispatch"| CIRC_S3TicketDispatch_AdjudicateDelegationReuse
        CIRC_S3TicketDispatch_AdjudicateDelegationReuse -->|"admitted_ticket_dispatch_plan"| CIRC_S3TicketDispatch_OUT_admitted_ticket_dispatch_plan
    end
    subgraph CIRC_S3TicketSettlement["S3TicketSettlement (cold: TicketSettlementContext<'a>)"]
        CIRC_S3TicketSettlement_IN_ticket_settlement_request(["ticket_settlement_request"])
        CIRC_S3TicketSettlement_ValidateSettlementRequest["ValidateSettlementRequest [Pure]"]
        CIRC_S3TicketSettlement_VerifyDeliveryAcceptance["VerifyDeliveryAcceptance [Pure]"]
        CIRC_S3TicketSettlement_EvaluateSettlementTransition["EvaluateSettlementTransition [Pure]"]
        CIRC_S3TicketSettlement_OUT_admitted_ticket_settlement(["admitted_ticket_settlement"])
        CIRC_S3TicketSettlement_IN_ticket_settlement_request -->|"ticket_settlement_request"| CIRC_S3TicketSettlement_ValidateSettlementRequest
        CIRC_S3TicketSettlement_ValidateSettlementRequest -->|"validated_settlement_request"| CIRC_S3TicketSettlement_VerifyDeliveryAcceptance
        CIRC_S3TicketSettlement_VerifyDeliveryAcceptance -->|"verified_settlement_acceptance"| CIRC_S3TicketSettlement_EvaluateSettlementTransition
        CIRC_S3TicketSettlement_EvaluateSettlementTransition -->|"admitted_ticket_settlement"| CIRC_S3TicketSettlement_OUT_admitted_ticket_settlement
    end
    subgraph CIRC_S3InFlightTicketIdsPlan["S3InFlightTicketIdsPlan (cold: InFlightTicketPolicyTable)"]
        CIRC_S3InFlightTicketIdsPlan_IN_in_flight_tickets_request(["in_flight_tickets_request"])
        CIRC_S3InFlightTicketIdsPlan_ClassifyInFlightTaskScopes["ClassifyInFlightTaskScopes [Pure]"]
        CIRC_S3InFlightTicketIdsPlan_SelectInFlightTicketIds["SelectInFlightTicketIds [Pure]"]
        CIRC_S3InFlightTicketIdsPlan_OUT_in_flight_tickets_selection(["in_flight_tickets_selection"])
        CIRC_S3InFlightTicketIdsPlan_IN_in_flight_tickets_request -->|"in_flight_tickets_request"| CIRC_S3InFlightTicketIdsPlan_ClassifyInFlightTaskScopes
        CIRC_S3InFlightTicketIdsPlan_ClassifyInFlightTaskScopes -->|"in_flight_task_scopes"| CIRC_S3InFlightTicketIdsPlan_SelectInFlightTicketIds
        CIRC_S3InFlightTicketIdsPlan_SelectInFlightTicketIds -->|"in_flight_tickets_selection"| CIRC_S3InFlightTicketIdsPlan_OUT_in_flight_tickets_selection
    end
    subgraph CIRC_S4TaskCloseTurn["S4TaskCloseTurn (cold: CloseTurnContext)"]
        CIRC_S4TaskCloseTurn_IN_close_turn_request(["close_turn_request"])
        CIRC_S4TaskCloseTurn_ValidateCloseTurnOwnership["ValidateCloseTurnOwnership [Pure]"]
        CIRC_S4TaskCloseTurn_AdjudicateCloseTurnConservation["AdjudicateCloseTurnConservation [Pure]"]
        CIRC_S4TaskCloseTurn_PlanCloseTurnSideEffects["PlanCloseTurnSideEffects [Pure]"]
        CIRC_S4TaskCloseTurn_OUT_admitted_close_turn(["admitted_close_turn"])
        CIRC_S4TaskCloseTurn_IN_close_turn_request -->|"close_turn_request"| CIRC_S4TaskCloseTurn_ValidateCloseTurnOwnership
        CIRC_S4TaskCloseTurn_ValidateCloseTurnOwnership -->|"validated_close_turn_ownership"| CIRC_S4TaskCloseTurn_AdjudicateCloseTurnConservation
        CIRC_S4TaskCloseTurn_AdjudicateCloseTurnConservation -->|"adjudicated_close_turn_conservation"| CIRC_S4TaskCloseTurn_PlanCloseTurnSideEffects
        CIRC_S4TaskCloseTurn_PlanCloseTurnSideEffects -->|"admitted_close_turn"| CIRC_S4TaskCloseTurn_OUT_admitted_close_turn
    end
    subgraph CIRC_S4TaskCreateAdmission["S4TaskCreateAdmission (cold: HashMap<String, Arc<TaskSnapshot>>)"]
        CIRC_S4TaskCreateAdmission_IN_task_create_request(["task_create_request"])
        CIRC_S4TaskCreateAdmission_ValidateInboundTrust["ValidateInboundTrust [Pure]"]
        CIRC_S4TaskCreateAdmission_NormalizeTaskIdentityAndLineage["NormalizeTaskIdentityAndLineage [Pure]"]
        CIRC_S4TaskCreateAdmission_AdjudicateWaitGraphAdmission["AdjudicateWaitGraphAdmission [Pure]"]
        CIRC_S4TaskCreateAdmission_OUT_admitted_task_create(["admitted_task_create"])
        CIRC_S4TaskCreateAdmission_IN_task_create_request -->|"task_create_request"| CIRC_S4TaskCreateAdmission_ValidateInboundTrust
        CIRC_S4TaskCreateAdmission_ValidateInboundTrust -->|"validated_task_create_trust"| CIRC_S4TaskCreateAdmission_NormalizeTaskIdentityAndLineage
        CIRC_S4TaskCreateAdmission_NormalizeTaskIdentityAndLineage -->|"normalized_task_create"| CIRC_S4TaskCreateAdmission_AdjudicateWaitGraphAdmission
        CIRC_S4TaskCreateAdmission_AdjudicateWaitGraphAdmission -->|"admitted_task_create"| CIRC_S4TaskCreateAdmission_OUT_admitted_task_create
    end
    subgraph CIRC_S4DeadUpstreamAuditDispatch["S4DeadUpstreamAuditDispatch (cold: DeadUpstreamAuditDispatchContext<'a>)"]
        CIRC_S4DeadUpstreamAuditDispatch_IN_dead_upstream_audit_dispatch(["dead_upstream_audit_dispatch_request"])
        CIRC_S4DeadUpstreamAuditDispatch_ResolveDeadUpstreamAuditScope["ResolveDeadUpstreamAuditScope [Pure]"]
        CIRC_S4DeadUpstreamAuditDispatch_PlanDeadUpstreamAuditDispatch["PlanDeadUpstreamAuditDispatch [Pure]"]
        CIRC_S4DeadUpstreamAuditDispatch_OUT_admitted_dead_upstream_audi(["admitted_dead_upstream_audit_dispatch"])
        CIRC_S4DeadUpstreamAuditDispatch_IN_dead_upstream_audit_dispatch -->|"dead_upstream_audit_dispatch_request"| CIRC_S4DeadUpstreamAuditDispatch_ResolveDeadUpstreamAuditScope
        CIRC_S4DeadUpstreamAuditDispatch_ResolveDeadUpstreamAuditScope -->|"resolved_dead_upstream_audit_scope"| CIRC_S4DeadUpstreamAuditDispatch_PlanDeadUpstreamAuditDispatch
        CIRC_S4DeadUpstreamAuditDispatch_PlanDeadUpstreamAuditDispatch -->|"admitted_dead_upstream_audit_dispatch"| CIRC_S4DeadUpstreamAuditDispatch_OUT_admitted_dead_upstream_audi
    end
    subgraph CIRC_S4DeadUpstreamCleanupHandoff["S4DeadUpstreamCleanupHandoff (cold: DeadUpstreamCleanupHandoffContext<'a>)"]
        CIRC_S4DeadUpstreamCleanupHandoff_IN_dead_upstream_cleanup_hando(["dead_upstream_cleanup_handoff_request"])
        CIRC_S4DeadUpstreamCleanupHandoff_EvaluateDeadUpstreamCleanupGat["EvaluateDeadUpstreamCleanupGate [Pure]"]
        CIRC_S4DeadUpstreamCleanupHandoff_BuildDeadUpstreamCleanupTask["BuildDeadUpstreamCleanupTask [Pure]"]
        CIRC_S4DeadUpstreamCleanupHandoff_OUT_admitted_dead_upstream_cle(["admitted_dead_upstream_cleanup_handoff"])
        CIRC_S4DeadUpstreamCleanupHandoff_IN_dead_upstream_cleanup_hando -->|"dead_upstream_cleanup_handoff_request"| CIRC_S4DeadUpstreamCleanupHandoff_EvaluateDeadUpstreamCleanupGat
        CIRC_S4DeadUpstreamCleanupHandoff_EvaluateDeadUpstreamCleanupGat -->|"evaluated_dead_upstream_cleanup_gate"| CIRC_S4DeadUpstreamCleanupHandoff_BuildDeadUpstreamCleanupTask
        CIRC_S4DeadUpstreamCleanupHandoff_BuildDeadUpstreamCleanupTask -->|"admitted_dead_upstream_cleanup_handoff"| CIRC_S4DeadUpstreamCleanupHandoff_OUT_admitted_dead_upstream_cle
    end
    subgraph CIRC_S4TaskMutation["S4TaskMutation (cold: TaskMutationContext<'a>)"]
        CIRC_S4TaskMutation_IN_task_mutation_request(["task_mutation_request"])
        CIRC_S4TaskMutation_ValidateTaskMutationTarget["ValidateTaskMutationTarget [Pure]"]
        CIRC_S4TaskMutation_PlanRunningDeliveryOrPatch["PlanRunningDeliveryOrPatch [Pure]"]
        CIRC_S4TaskMutation_OUT_admitted_task_mutation(["admitted_task_mutation"])
        CIRC_S4TaskMutation_IN_task_mutation_request -->|"task_mutation_request"| CIRC_S4TaskMutation_ValidateTaskMutationTarget
        CIRC_S4TaskMutation_ValidateTaskMutationTarget -->|"validated_task_mutation_target"| CIRC_S4TaskMutation_PlanRunningDeliveryOrPatch
        CIRC_S4TaskMutation_PlanRunningDeliveryOrPatch -->|"admitted_task_mutation"| CIRC_S4TaskMutation_OUT_admitted_task_mutation
    end
    subgraph CIRC_S4TaskCloseSettlementPlan["S4TaskCloseSettlementPlan (cold: TaskCloseSettlementContext<'a>)"]
        CIRC_S4TaskCloseSettlementPlan_IN_close_settlement_req(["close_settlement_req"])
        CIRC_S4TaskCloseSettlementPlan_AdjudicateCloseAuthorityAndDescen["AdjudicateCloseAuthorityAndDescendants [Pure]"]
        CIRC_S4TaskCloseSettlementPlan_ResolveCloseDeliveryAndProcessLab["ResolveCloseDeliveryAndProcessLabel [Pure]"]
        CIRC_S4TaskCloseSettlementPlan_ReconcileCloseTerminalPlanSteps["ReconcileCloseTerminalPlanSteps [Pure]"]
        CIRC_S4TaskCloseSettlementPlan_OUT_close_settlement_plan(["close_settlement_plan"])
        CIRC_S4TaskCloseSettlementPlan_IN_close_settlement_req -->|"close_settlement_req"| CIRC_S4TaskCloseSettlementPlan_AdjudicateCloseAuthorityAndDescen
        CIRC_S4TaskCloseSettlementPlan_AdjudicateCloseAuthorityAndDescen -->|"authorized_close"| CIRC_S4TaskCloseSettlementPlan_ResolveCloseDeliveryAndProcessLab
        CIRC_S4TaskCloseSettlementPlan_ResolveCloseDeliveryAndProcessLab -->|"resolved_close_delivery"| CIRC_S4TaskCloseSettlementPlan_ReconcileCloseTerminalPlanSteps
        CIRC_S4TaskCloseSettlementPlan_ReconcileCloseTerminalPlanSteps -->|"close_settlement_plan"| CIRC_S4TaskCloseSettlementPlan_OUT_close_settlement_plan
    end
    subgraph CIRC_S2StorageRetentionSweepPlan["S2StorageRetentionSweepPlan (cold: StorageRetentionContext<'a>)"]
        CIRC_S2StorageRetentionSweepPlan_IN_retention_sweep_req(["retention_sweep_req"])
        CIRC_S2StorageRetentionSweepPlan_SelectTier1AutoArchiveCandidate["SelectTier1AutoArchiveCandidates [Pure]"]
        CIRC_S2StorageRetentionSweepPlan_AdjudicateTier2QuotaAndAlertPla["AdjudicateTier2QuotaAndAlertPlan [Pure]"]
        CIRC_S2StorageRetentionSweepPlan_RankTier2HeavyBlobCandidates["RankTier2HeavyBlobCandidates [Pure]"]
        CIRC_S2StorageRetentionSweepPlan_OUT_retention_sweep_plan(["retention_sweep_plan"])
        CIRC_S2StorageRetentionSweepPlan_IN_retention_sweep_req -->|"retention_sweep_req"| CIRC_S2StorageRetentionSweepPlan_SelectTier1AutoArchiveCandidate
        CIRC_S2StorageRetentionSweepPlan_SelectTier1AutoArchiveCandidate -->|"after_tier1_archive"| CIRC_S2StorageRetentionSweepPlan_AdjudicateTier2QuotaAndAlertPla
        CIRC_S2StorageRetentionSweepPlan_AdjudicateTier2QuotaAndAlertPla -->|"after_tier2_quota"| CIRC_S2StorageRetentionSweepPlan_RankTier2HeavyBlobCandidates
        CIRC_S2StorageRetentionSweepPlan_RankTier2HeavyBlobCandidates -->|"retention_sweep_plan"| CIRC_S2StorageRetentionSweepPlan_OUT_retention_sweep_plan
    end
    subgraph CIRC_S4SwarmTaskSpawn["S4SwarmTaskSpawn (cold: SwarmSpawnContext<'a>)"]
        CIRC_S4SwarmTaskSpawn_IN_swarm_task_spawn_request(["swarm_task_spawn_request"])
        CIRC_S4SwarmTaskSpawn_ResolveSwarmRouteAndReplay["ResolveSwarmRouteAndReplay [Pure]"]
        CIRC_S4SwarmTaskSpawn_AdjudicateSwarmClassificationAndArchive["AdjudicateSwarmClassificationAndArchive [Pure]"]
        CIRC_S4SwarmTaskSpawn_EnforceBreakerLineageAndDirective["EnforceBreakerLineageAndDirective [Pure]"]
        CIRC_S4SwarmTaskSpawn_BuildAdmittedSwarmSpawnPlan["BuildAdmittedSwarmSpawnPlan [Pure]"]
        CIRC_S4SwarmTaskSpawn_OUT_admitted_swarm_spawn_plan(["admitted_swarm_spawn_plan"])
        CIRC_S4SwarmTaskSpawn_IN_swarm_task_spawn_request -->|"swarm_task_spawn_request"| CIRC_S4SwarmTaskSpawn_ResolveSwarmRouteAndReplay
        CIRC_S4SwarmTaskSpawn_ResolveSwarmRouteAndReplay -->|"resolved_swarm_route"| CIRC_S4SwarmTaskSpawn_AdjudicateSwarmClassificationAndArchive
        CIRC_S4SwarmTaskSpawn_AdjudicateSwarmClassificationAndArchive -->|"adjudicated_swarm_archive"| CIRC_S4SwarmTaskSpawn_EnforceBreakerLineageAndDirective
        CIRC_S4SwarmTaskSpawn_EnforceBreakerLineageAndDirective -->|"enriched_swarm_directive"| CIRC_S4SwarmTaskSpawn_BuildAdmittedSwarmSpawnPlan
        CIRC_S4SwarmTaskSpawn_BuildAdmittedSwarmSpawnPlan -->|"admitted_swarm_spawn_plan"| CIRC_S4SwarmTaskSpawn_OUT_admitted_swarm_spawn_plan
    end
    subgraph CIRC_S4TaskWakeup["S4TaskWakeup (cold: TaskWakeupContext<'a>)"]
        CIRC_S4TaskWakeup_IN_task_wakeup_request(["task_wakeup_request"])
        CIRC_S4TaskWakeup_L0IdempotencyGate["L0IdempotencyGate [Pure]"]
        CIRC_S4TaskWakeup_PlanTaskWakeupRoute["PlanTaskWakeupRoute [Pure]"]
        CIRC_S4TaskWakeup_OUT_admitted_task_wakeup(["admitted_task_wakeup"])
        CIRC_S4TaskWakeup_IN_task_wakeup_request -->|"task_wakeup_request"| CIRC_S4TaskWakeup_L0IdempotencyGate
        CIRC_S4TaskWakeup_L0IdempotencyGate -->|"wakeup_idempotency_checked"| CIRC_S4TaskWakeup_PlanTaskWakeupRoute
        CIRC_S4TaskWakeup_PlanTaskWakeupRoute -->|"admitted_task_wakeup"| CIRC_S4TaskWakeup_OUT_admitted_task_wakeup
    end
    subgraph CIRC_S5ToolSandboxPlan["S5ToolSandboxPlan (cold: ToolSandboxContext)"]
        CIRC_S5ToolSandboxPlan_IN_tool_sandbox_request(["tool_sandbox_request"])
        CIRC_S5ToolSandboxPlan_ClassifyToolSurface["ClassifyToolSurface [Pure]"]
        CIRC_S5ToolSandboxPlan_AttributeReadonlyAndCapability["AttributeReadonlyAndCapability [Pure]"]
        CIRC_S5ToolSandboxPlan_EnforceWorkspaceAndSafetyBoundary["EnforceWorkspaceAndSafetyBoundary [Pure]"]
        CIRC_S5ToolSandboxPlan_SynthesizeToolExecutionPlan["SynthesizeToolExecutionPlan [Pure]"]
        CIRC_S5ToolSandboxPlan_OUT_admitted_tool_execution(["admitted_tool_execution"])
        CIRC_S5ToolSandboxPlan_IN_tool_sandbox_request -->|"tool_sandbox_request"| CIRC_S5ToolSandboxPlan_ClassifyToolSurface
        CIRC_S5ToolSandboxPlan_ClassifyToolSurface -->|"classified_tool_surface"| CIRC_S5ToolSandboxPlan_AttributeReadonlyAndCapability
        CIRC_S5ToolSandboxPlan_AttributeReadonlyAndCapability -->|"capability_attributed_tool"| CIRC_S5ToolSandboxPlan_EnforceWorkspaceAndSafetyBoundary
        CIRC_S5ToolSandboxPlan_EnforceWorkspaceAndSafetyBoundary -->|"boundary_cleared_tool"| CIRC_S5ToolSandboxPlan_SynthesizeToolExecutionPlan
        CIRC_S5ToolSandboxPlan_SynthesizeToolExecutionPlan -->|"admitted_tool_execution"| CIRC_S5ToolSandboxPlan_OUT_admitted_tool_execution
    end
    subgraph CIRC_S5AgyContextPreparationPlan["S5AgyContextPreparationPlan (cold: AgyContextPrepContext<'a>)"]
        CIRC_S5AgyContextPreparationPlan_IN_agy_prep_req(["agy_prep_req"])
        CIRC_S5AgyContextPreparationPlan_AppendLiveSwarmInputsAndEvaluat["AppendLiveSwarmInputsAndEvaluateResume [Pure]"]
        CIRC_S5AgyContextPreparationPlan_RenderFullAgyPayloadAndFoldIfNe["RenderFullAgyPayloadAndFoldIfNeeded [Pure]"]
        CIRC_S5AgyContextPreparationPlan_OUT_admitted_agy_context(["admitted_agy_context"])
        CIRC_S5AgyContextPreparationPlan_IN_agy_prep_req -->|"agy_prep_req"| CIRC_S5AgyContextPreparationPlan_AppendLiveSwarmInputsAndEvaluat
        CIRC_S5AgyContextPreparationPlan_AppendLiveSwarmInputsAndEvaluat -->|"agy_resume_eval"| CIRC_S5AgyContextPreparationPlan_RenderFullAgyPayloadAndFoldIfNe
        CIRC_S5AgyContextPreparationPlan_RenderFullAgyPayloadAndFoldIfNe -->|"admitted_agy_context"| CIRC_S5AgyContextPreparationPlan_OUT_admitted_agy_context
    end
    subgraph CIRC_S5LocalBrowserStrategyPlan["S5LocalBrowserStrategyPlan (cold: LocalBrowserStrategyTable)"]
        CIRC_S5LocalBrowserStrategyPlan_IN_local_browser_capabilities(["local_browser_capabilities"])
        CIRC_S5LocalBrowserStrategyPlan_AdjudicateLocalBrowserStrategy["AdjudicateLocalBrowserStrategy [Pure]"]
        CIRC_S5LocalBrowserStrategyPlan_RenderLocalBrowserEnvSection["RenderLocalBrowserEnvSection [Pure]"]
        CIRC_S5LocalBrowserStrategyPlan_OUT_local_browser_strategy_resol(["local_browser_strategy_resolution"])
        CIRC_S5LocalBrowserStrategyPlan_IN_local_browser_capabilities -->|"local_browser_capabilities"| CIRC_S5LocalBrowserStrategyPlan_AdjudicateLocalBrowserStrategy
        CIRC_S5LocalBrowserStrategyPlan_AdjudicateLocalBrowserStrategy -->|"adjudicated_local_browser_port"| CIRC_S5LocalBrowserStrategyPlan_RenderLocalBrowserEnvSection
        CIRC_S5LocalBrowserStrategyPlan_RenderLocalBrowserEnvSection -->|"local_browser_strategy_resolution"| CIRC_S5LocalBrowserStrategyPlan_OUT_local_browser_strategy_resol
    end
    subgraph CIRC_S5StaticSystemPromptPlan["S5StaticSystemPromptPlan (cold: WorkspaceInstructionPolicyTable)"]
        CIRC_S5StaticSystemPromptPlan_IN_static_prompt_assemble_request(["static_prompt_assemble_request"])
        CIRC_S5StaticSystemPromptPlan_SelectRoleWorkspaceBreakdown["SelectRoleWorkspaceBreakdown [Pure]"]
        CIRC_S5StaticSystemPromptPlan_ResolveLocalBrowserEnv["ResolveLocalBrowserEnv [Pure]"]
        CIRC_S5StaticSystemPromptPlan_RenderStaticSystemPromptBlocks["RenderStaticSystemPromptBlocks [Pure]"]
        CIRC_S5StaticSystemPromptPlan_OUT_assembled_static_system_prompt(["assembled_static_system_prompt"])
        CIRC_S5StaticSystemPromptPlan_IN_static_prompt_assemble_request -->|"static_prompt_assemble_request"| CIRC_S5StaticSystemPromptPlan_SelectRoleWorkspaceBreakdown
        CIRC_S5StaticSystemPromptPlan_SelectRoleWorkspaceBreakdown -->|"role_workspace_breakdown_port"| CIRC_S5StaticSystemPromptPlan_ResolveLocalBrowserEnv
        CIRC_S5StaticSystemPromptPlan_ResolveLocalBrowserEnv -->|"resolved_role_instruction_port"| CIRC_S5StaticSystemPromptPlan_RenderStaticSystemPromptBlocks
        CIRC_S5StaticSystemPromptPlan_RenderStaticSystemPromptBlocks -->|"assembled_static_system_prompt"| CIRC_S5StaticSystemPromptPlan_OUT_assembled_static_system_prompt
    end
    subgraph CIRC_S5TurnContextPrefixAndResumePlan["S5TurnContextPrefixAndResumePlan (cold: TurnContextPrefixContext<'a>)"]
        CIRC_S5TurnContextPrefixAndResumePlan_IN_prefix_req(["prefix_req"])
        CIRC_S5TurnContextPrefixAndResumePlan_ResolveTurnDirectiveFromJo["ResolveTurnDirectiveFromJournal [Pure]"]
        CIRC_S5TurnContextPrefixAndResumePlan_ComposeFrozenPrefixAndHand["ComposeFrozenPrefixAndHandoff [Pure]"]
        CIRC_S5TurnContextPrefixAndResumePlan_ReconcileCachedLiveResumeP["ReconcileCachedLiveResumePrefix [Pure]"]
        CIRC_S5TurnContextPrefixAndResumePlan_OUT_admitted_prefix_plan(["admitted_prefix_plan"])
        CIRC_S5TurnContextPrefixAndResumePlan_IN_prefix_req -->|"prefix_req"| CIRC_S5TurnContextPrefixAndResumePlan_ResolveTurnDirectiveFromJo
        CIRC_S5TurnContextPrefixAndResumePlan_ResolveTurnDirectiveFromJo -->|"resolved_directive"| CIRC_S5TurnContextPrefixAndResumePlan_ComposeFrozenPrefixAndHand
        CIRC_S5TurnContextPrefixAndResumePlan_ComposeFrozenPrefixAndHand -->|"composed_prefix"| CIRC_S5TurnContextPrefixAndResumePlan_ReconcileCachedLiveResumeP
        CIRC_S5TurnContextPrefixAndResumePlan_ReconcileCachedLiveResumeP -->|"admitted_prefix_plan"| CIRC_S5TurnContextPrefixAndResumePlan_OUT_admitted_prefix_plan
    end
    subgraph CIRC_S5CheckpointRotationCommitPlan["S5CheckpointRotationCommitPlan (cold: CheckpointRotationCommitContext<'a>)"]
        CIRC_S5CheckpointRotationCommitPlan_IN_rotation_commit_req(["rotation_commit_req"])
        CIRC_S5CheckpointRotationCommitPlan_L0ThresholdFold["L0ThresholdFold [Pure]"]
        CIRC_S5CheckpointRotationCommitPlan_SplitDisplacedRetainedStepsO["SplitDisplacedRetainedStepsOrPublish [Pure]"]
        CIRC_S5CheckpointRotationCommitPlan_OUT_admitted_rotation_decisi(["admitted_rotation_decision"])
        CIRC_S5CheckpointRotationCommitPlan_IN_rotation_commit_req -->|"rotation_commit_req"| CIRC_S5CheckpointRotationCommitPlan_L0ThresholdFold
        CIRC_S5CheckpointRotationCommitPlan_L0ThresholdFold -->|"post_rotation_budget"| CIRC_S5CheckpointRotationCommitPlan_SplitDisplacedRetainedStepsO
        CIRC_S5CheckpointRotationCommitPlan_SplitDisplacedRetainedStepsO -->|"admitted_rotation_decision"| CIRC_S5CheckpointRotationCommitPlan_OUT_admitted_rotation_decisi
    end
    subgraph CIRC_S5StepContextBudgetPlan["S5StepContextBudgetPlan (cold: StepContextBudgetContext<'a>)"]
        CIRC_S5StepContextBudgetPlan_IN_step_budget_req(["step_budget_req"])
        CIRC_S5StepContextBudgetPlan_EvaluateLiveAndFoldedWindow["EvaluateLiveAndFoldedWindow [Pure]"]
        CIRC_S5StepContextBudgetPlan_SliceCheckpointRotationWindow["SliceCheckpointRotationWindow [Pure]"]
        CIRC_S5StepContextBudgetPlan_FitAuxiliaryCompactionPrompt["FitAuxiliaryCompactionPrompt [Pure]"]
        CIRC_S5StepContextBudgetPlan_OUT_admitted_step_budget(["admitted_step_budget"])
        CIRC_S5StepContextBudgetPlan_IN_step_budget_req -->|"step_budget_req"| CIRC_S5StepContextBudgetPlan_EvaluateLiveAndFoldedWindow
        CIRC_S5StepContextBudgetPlan_EvaluateLiveAndFoldedWindow -->|"live_folded_eval"| CIRC_S5StepContextBudgetPlan_SliceCheckpointRotationWindow
        CIRC_S5StepContextBudgetPlan_SliceCheckpointRotationWindow -->|"sliced_rotation_window"| CIRC_S5StepContextBudgetPlan_FitAuxiliaryCompactionPrompt
        CIRC_S5StepContextBudgetPlan_FitAuxiliaryCompactionPrompt -->|"admitted_step_budget"| CIRC_S5StepContextBudgetPlan_OUT_admitted_step_budget
    end
    subgraph CIRC_S5TurnContextTailProjectionPlan["S5TurnContextTailProjectionPlan (cold: TurnContextTailContext<'a>)"]
        CIRC_S5TurnContextTailProjectionPlan_IN_tail_req(["tail_req"])
        CIRC_S5TurnContextTailProjectionPlan_ApplySavedHandoffTailToLive["ApplySavedHandoffTailToLive [Pure]"]
        CIRC_S5TurnContextTailProjectionPlan_FoldJournalFollowupAndRunti["FoldJournalFollowupAndRuntimeNotices [Pure]"]
        CIRC_S5TurnContextTailProjectionPlan_ComposeTailLayersAndDiagnos["ComposeTailLayersAndDiagnosis [Pure]"]
        CIRC_S5TurnContextTailProjectionPlan_OUT_admitted_context_assemb(["admitted_context_assembly"])
        CIRC_S5TurnContextTailProjectionPlan_IN_tail_req -->|"tail_req"| CIRC_S5TurnContextTailProjectionPlan_ApplySavedHandoffTailToLive
        CIRC_S5TurnContextTailProjectionPlan_ApplySavedHandoffTailToLive -->|"handoff_applied"| CIRC_S5TurnContextTailProjectionPlan_FoldJournalFollowupAndRunti
        CIRC_S5TurnContextTailProjectionPlan_FoldJournalFollowupAndRunti -->|"folded_tail_inputs"| CIRC_S5TurnContextTailProjectionPlan_ComposeTailLayersAndDiagnos
        CIRC_S5TurnContextTailProjectionPlan_ComposeTailLayersAndDiagnos -->|"admitted_context_assembly"| CIRC_S5TurnContextTailProjectionPlan_OUT_admitted_context_assemb
    end
    subgraph CIRC_S5OwnershipReturnSettlement["S5OwnershipReturnSettlement (cold: OwnershipReturnContext<'a>)"]
        CIRC_S5OwnershipReturnSettlement_IN_ownership_return_settlement_(["ownership_return_settlement_request"])
        CIRC_S5OwnershipReturnSettlement_ResolveOwnershipReturnReceiver["ResolveOwnershipReturnReceiver [Pure]"]
        CIRC_S5OwnershipReturnSettlement_BuildOwnershipReturnSettlementP["BuildOwnershipReturnSettlementPlan [Pure]"]
        CIRC_S5OwnershipReturnSettlement_OUT_admitted_ownership_return_s(["admitted_ownership_return_settlement"])
        CIRC_S5OwnershipReturnSettlement_IN_ownership_return_settlement_ -->|"ownership_return_settlement_request"| CIRC_S5OwnershipReturnSettlement_ResolveOwnershipReturnReceiver
        CIRC_S5OwnershipReturnSettlement_ResolveOwnershipReturnReceiver -->|"resolved_ownership_receiver"| CIRC_S5OwnershipReturnSettlement_BuildOwnershipReturnSettlementP
        CIRC_S5OwnershipReturnSettlement_BuildOwnershipReturnSettlementP -->|"admitted_ownership_return_settlement"| CIRC_S5OwnershipReturnSettlement_OUT_admitted_ownership_return_s
    end
    subgraph CIRC_S5HybridPeerHandoffSettlement["S5HybridPeerHandoffSettlement (cold: HybridPeerHandoffContext<'a>)"]
        CIRC_S5HybridPeerHandoffSettlement_IN_hybrid_peer_handoff_reques(["hybrid_peer_handoff_request"])
        CIRC_S5HybridPeerHandoffSettlement_ResolveHybridPeerHandoffTarge["ResolveHybridPeerHandoffTarget [Pure]"]
        CIRC_S5HybridPeerHandoffSettlement_BuildHybridPeerHandoffSettlem["BuildHybridPeerHandoffSettlementPlan [Pure]"]
        CIRC_S5HybridPeerHandoffSettlement_OUT_admitted_hybrid_peer_hand(["admitted_hybrid_peer_handoff_plan"])
        CIRC_S5HybridPeerHandoffSettlement_IN_hybrid_peer_handoff_reques -->|"hybrid_peer_handoff_request"| CIRC_S5HybridPeerHandoffSettlement_ResolveHybridPeerHandoffTarge
        CIRC_S5HybridPeerHandoffSettlement_ResolveHybridPeerHandoffTarge -->|"resolved_hybrid_peer_target"| CIRC_S5HybridPeerHandoffSettlement_BuildHybridPeerHandoffSettlem
        CIRC_S5HybridPeerHandoffSettlement_BuildHybridPeerHandoffSettlem -->|"admitted_hybrid_peer_handoff_plan"| CIRC_S5HybridPeerHandoffSettlement_OUT_admitted_hybrid_peer_hand
    end
    subgraph CIRC_S5PiRpcTurnSettlement["S5PiRpcTurnSettlement (cold: S5PiRpcTurnSettlementPolicyTable)"]
        CIRC_S5PiRpcTurnSettlement_IN_pi_rpc_turn_settlement_request(["pi_rpc_turn_settlement_request"])
        CIRC_S5PiRpcTurnSettlement_ValidatePiRpcTurnSettlement["ValidatePiRpcTurnSettlement [Pure]"]
        CIRC_S5PiRpcTurnSettlement_SelectPiRpcTurnSettlementAction["SelectPiRpcTurnSettlementAction [Pure]"]
        CIRC_S5PiRpcTurnSettlement_OUT_pi_rpc_turn_settlement_action(["pi_rpc_turn_settlement_action"])
        CIRC_S5PiRpcTurnSettlement_IN_pi_rpc_turn_settlement_request -->|"pi_rpc_turn_settlement_request"| CIRC_S5PiRpcTurnSettlement_ValidatePiRpcTurnSettlement
        CIRC_S5PiRpcTurnSettlement_ValidatePiRpcTurnSettlement -->|"validated_pi_rpc_turn_settlement"| CIRC_S5PiRpcTurnSettlement_SelectPiRpcTurnSettlementAction
        CIRC_S5PiRpcTurnSettlement_SelectPiRpcTurnSettlementAction -->|"pi_rpc_turn_settlement_action"| CIRC_S5PiRpcTurnSettlement_OUT_pi_rpc_turn_settlement_action
    end
    subgraph CIRC_S5DelegatedTurnFinishPlan["S5DelegatedTurnFinishPlan (cold: DelegatedTurnFinishContext<'a>)"]
        CIRC_S5DelegatedTurnFinishPlan_IN_delegated_finish_req(["delegated_finish_req"])
        CIRC_S5DelegatedTurnFinishPlan_DetectExplicitDelegatedReviewerVe["DetectExplicitDelegatedReviewerVerdict [Pure]"]
        CIRC_S5DelegatedTurnFinishPlan_SynthesizeDelegatedCloseToolCalls["SynthesizeDelegatedCloseToolCalls [Pure]"]
        CIRC_S5DelegatedTurnFinishPlan_OUT_admitted_delegated_finish_pla(["admitted_delegated_finish_plan"])
        CIRC_S5DelegatedTurnFinishPlan_IN_delegated_finish_req -->|"delegated_finish_req"| CIRC_S5DelegatedTurnFinishPlan_DetectExplicitDelegatedReviewerVe
        CIRC_S5DelegatedTurnFinishPlan_DetectExplicitDelegatedReviewerVe -->|"detected_verdict"| CIRC_S5DelegatedTurnFinishPlan_SynthesizeDelegatedCloseToolCalls
        CIRC_S5DelegatedTurnFinishPlan_SynthesizeDelegatedCloseToolCalls -->|"admitted_delegated_finish_plan"| CIRC_S5DelegatedTurnFinishPlan_OUT_admitted_delegated_finish_pla
    end
    subgraph CIRC_S5TurnEndJournalMutationPlan["S5TurnEndJournalMutationPlan (cold: TurnEndJournalMutationContext<'a>)"]
        CIRC_S5TurnEndJournalMutationPlan_IN_journal_mutation_req(["journal_mutation_req"])
        CIRC_S5TurnEndJournalMutationPlan_ResolveRollbackOrPreCheckpoint["ResolveRollbackOrPreCheckpointUpdates [Pure]"]
        CIRC_S5TurnEndJournalMutationPlan_BuildTurnEndCheckpointMutation["BuildTurnEndCheckpointMutationSpec [Pure]"]
        CIRC_S5TurnEndJournalMutationPlan_OUT_admitted_journal_mutation_(["admitted_journal_mutation_plan"])
        CIRC_S5TurnEndJournalMutationPlan_IN_journal_mutation_req -->|"journal_mutation_req"| CIRC_S5TurnEndJournalMutationPlan_ResolveRollbackOrPreCheckpoint
        CIRC_S5TurnEndJournalMutationPlan_ResolveRollbackOrPreCheckpoint -->|"pre_checkpoint_updates"| CIRC_S5TurnEndJournalMutationPlan_BuildTurnEndCheckpointMutation
        CIRC_S5TurnEndJournalMutationPlan_BuildTurnEndCheckpointMutation -->|"admitted_journal_mutation_plan"| CIRC_S5TurnEndJournalMutationPlan_OUT_admitted_journal_mutation_
    end
    subgraph CIRC_S5DelegatedOutcomeNoticePlan["S5DelegatedOutcomeNoticePlan (cold: DelegatedOutcomeNoticeContext<'a>)"]
        CIRC_S5DelegatedOutcomeNoticePlan_IN_delegated_outcome_notice_re(["delegated_outcome_notice_req"])
        CIRC_S5DelegatedOutcomeNoticePlan_AdjudicateDelegatedOutcomeNoti["AdjudicateDelegatedOutcomeNoticeKind [Pure]"]
        CIRC_S5DelegatedOutcomeNoticePlan_FormatDelegatedOutcomeNotice["FormatDelegatedOutcomeNotice [Pure]"]
        CIRC_S5DelegatedOutcomeNoticePlan_OUT_formatted_delegated_outcom(["formatted_delegated_outcome_notice"])
        CIRC_S5DelegatedOutcomeNoticePlan_IN_delegated_outcome_notice_re -->|"delegated_outcome_notice_req"| CIRC_S5DelegatedOutcomeNoticePlan_AdjudicateDelegatedOutcomeNoti
        CIRC_S5DelegatedOutcomeNoticePlan_AdjudicateDelegatedOutcomeNoti -->|"delegated_outcome_notice_kind"| CIRC_S5DelegatedOutcomeNoticePlan_FormatDelegatedOutcomeNotice
        CIRC_S5DelegatedOutcomeNoticePlan_FormatDelegatedOutcomeNotice -->|"formatted_delegated_outcome_notice"| CIRC_S5DelegatedOutcomeNoticePlan_OUT_formatted_delegated_outcom
    end
    subgraph CIRC_S5TurnEndPostCommitPlan["S5TurnEndPostCommitPlan (cold: TurnEndPostCommitContext<'a>)"]
        CIRC_S5TurnEndPostCommitPlan_IN_post_commit_req(["post_commit_req"])
        CIRC_S5TurnEndPostCommitPlan_AdjudicatePostCommitEffectChoreogra["AdjudicatePostCommitEffectChoreography [Pure]"]
        CIRC_S5TurnEndPostCommitPlan_SynthesizeBoardCatchupAndReviewOkNo["SynthesizeBoardCatchupAndReviewOkNotices [Pure]"]
        CIRC_S5TurnEndPostCommitPlan_OUT_admitted_post_commit_plan(["admitted_post_commit_plan"])
        CIRC_S5TurnEndPostCommitPlan_IN_post_commit_req -->|"post_commit_req"| CIRC_S5TurnEndPostCommitPlan_AdjudicatePostCommitEffectChoreogra
        CIRC_S5TurnEndPostCommitPlan_AdjudicatePostCommitEffectChoreogra -->|"post_commit_choreography"| CIRC_S5TurnEndPostCommitPlan_SynthesizeBoardCatchupAndReviewOkNo
        CIRC_S5TurnEndPostCommitPlan_SynthesizeBoardCatchupAndReviewOkNo -->|"admitted_post_commit_plan"| CIRC_S5TurnEndPostCommitPlan_OUT_admitted_post_commit_plan
    end
    subgraph CIRC_S5StreamAttemptAdjudicator["S5StreamAttemptAdjudicator (cold: StreamAttemptSettlementContext<'a>)"]
        CIRC_S5StreamAttemptAdjudicator_IN_stream_attempt_settlement_req(["stream_attempt_settlement_request"])
        CIRC_S5StreamAttemptAdjudicator_ClassifyStreamAttemptTermination["ClassifyStreamAttemptTermination [Pure]"]
        CIRC_S5StreamAttemptAdjudicator_SynthesizeStreamAttemptOutcome["SynthesizeStreamAttemptOutcome [Pure]"]
        CIRC_S5StreamAttemptAdjudicator_OUT_stream_attempt_settlement_ou(["stream_attempt_settlement_outcome"])
        CIRC_S5StreamAttemptAdjudicator_IN_stream_attempt_settlement_req -->|"stream_attempt_settlement_request"| CIRC_S5StreamAttemptAdjudicator_ClassifyStreamAttemptTermination
        CIRC_S5StreamAttemptAdjudicator_ClassifyStreamAttemptTermination -->|"classified_stream_attempt"| CIRC_S5StreamAttemptAdjudicator_SynthesizeStreamAttemptOutcome
        CIRC_S5StreamAttemptAdjudicator_SynthesizeStreamAttemptOutcome -->|"stream_attempt_settlement_outcome"| CIRC_S5StreamAttemptAdjudicator_OUT_stream_attempt_settlement_ou
    end
    subgraph CIRC_S5StreamStepOutputAdjudicator["S5StreamStepOutputAdjudicator (cold: StreamStepOutputContext<'a>)"]
        CIRC_S5StreamStepOutputAdjudicator_IN_stream_step_output_request(["stream_step_output_request"])
        CIRC_S5StreamStepOutputAdjudicator_NormalizeModelOutputTelemetry["NormalizeModelOutputTelemetry [Pure]"]
        CIRC_S5StreamStepOutputAdjudicator_SynthesizePostDecisionOutputP["SynthesizePostDecisionOutputPlan [Pure]"]
        CIRC_S5StreamStepOutputAdjudicator_OUT_stream_step_output_plan(["stream_step_output_plan"])
        CIRC_S5StreamStepOutputAdjudicator_IN_stream_step_output_request -->|"stream_step_output_request"| CIRC_S5StreamStepOutputAdjudicator_NormalizeModelOutputTelemetry
        CIRC_S5StreamStepOutputAdjudicator_NormalizeModelOutputTelemetry -->|"normalized_output_telemetry"| CIRC_S5StreamStepOutputAdjudicator_SynthesizePostDecisionOutputP
        CIRC_S5StreamStepOutputAdjudicator_SynthesizePostDecisionOutputP -->|"stream_step_output_plan"| CIRC_S5StreamStepOutputAdjudicator_OUT_stream_step_output_plan
    end
    subgraph CIRC_S5StreamStepErrorAdjudicator["S5StreamStepErrorAdjudicator (cold: StreamStepErrorContext<'a>)"]
        CIRC_S5StreamStepErrorAdjudicator_IN_stream_step_error_request(["stream_step_error_request"])
        CIRC_S5StreamStepErrorAdjudicator_ClassifyAndResolveStreamErrorD["ClassifyAndResolveStreamErrorDecision [Pure]"]
        CIRC_S5StreamStepErrorAdjudicator_SynthesizeStreamErrorSettlemen["SynthesizeStreamErrorSettlementPlan [Pure]"]
        CIRC_S5StreamStepErrorAdjudicator_OUT_stream_step_error_plan(["stream_step_error_plan"])
        CIRC_S5StreamStepErrorAdjudicator_IN_stream_step_error_request -->|"stream_step_error_request"| CIRC_S5StreamStepErrorAdjudicator_ClassifyAndResolveStreamErrorD
        CIRC_S5StreamStepErrorAdjudicator_ClassifyAndResolveStreamErrorD -->|"resolved_stream_error_decision"| CIRC_S5StreamStepErrorAdjudicator_SynthesizeStreamErrorSettlemen
        CIRC_S5StreamStepErrorAdjudicator_SynthesizeStreamErrorSettlemen -->|"stream_step_error_plan"| CIRC_S5StreamStepErrorAdjudicator_OUT_stream_step_error_plan
    end
    subgraph CIRC_S5CheckpointRotationResponse["S5CheckpointRotationResponse (cold: S5CheckpointRotationPolicyTable)"]
        CIRC_S5CheckpointRotationResponse_IN_checkpoint_rotation_respons(["checkpoint_rotation_response_request"])
        CIRC_S5CheckpointRotationResponse_EvaluateRotationResponseGuard["EvaluateRotationResponseGuard [Pure]"]
        CIRC_S5CheckpointRotationResponse_DecideCheckpointRotationAction["DecideCheckpointRotationAction [Pure]"]
        CIRC_S5CheckpointRotationResponse_OUT_checkpoint_rotation_action(["checkpoint_rotation_action"])
        CIRC_S5CheckpointRotationResponse_IN_checkpoint_rotation_respons -->|"checkpoint_rotation_response_request"| CIRC_S5CheckpointRotationResponse_EvaluateRotationResponseGuard
        CIRC_S5CheckpointRotationResponse_EvaluateRotationResponseGuard -->|"guarded_checkpoint_rotation_response"| CIRC_S5CheckpointRotationResponse_DecideCheckpointRotationAction
        CIRC_S5CheckpointRotationResponse_DecideCheckpointRotationAction -->|"checkpoint_rotation_action"| CIRC_S5CheckpointRotationResponse_OUT_checkpoint_rotation_action
    end
    subgraph CIRC_S5ReviewAcceptance["S5ReviewAcceptance (cold: S5ReviewAcceptancePolicyTable)"]
        CIRC_S5ReviewAcceptance_IN_review_acceptance_request(["review_acceptance_request"])
        CIRC_S5ReviewAcceptance_ValidateReviewSubject["ValidateReviewSubject [Pure]"]
        CIRC_S5ReviewAcceptance_AdjudicateEngineeringDelivery["AdjudicateEngineeringDelivery [Pure]"]
        CIRC_S5ReviewAcceptance_OUT_admitted_review_acceptance(["admitted_review_acceptance"])
        CIRC_S5ReviewAcceptance_IN_review_acceptance_request -->|"review_acceptance_request"| CIRC_S5ReviewAcceptance_ValidateReviewSubject
        CIRC_S5ReviewAcceptance_ValidateReviewSubject -->|"validated_review_subject"| CIRC_S5ReviewAcceptance_AdjudicateEngineeringDelivery
        CIRC_S5ReviewAcceptance_AdjudicateEngineeringDelivery -->|"admitted_review_acceptance"| CIRC_S5ReviewAcceptance_OUT_admitted_review_acceptance
    end
    subgraph CIRC_S5ReviewTierPlan["S5ReviewTierPlan (cold: S5ReviewTierPlanPolicyTable)"]
        CIRC_S5ReviewTierPlan_IN_review_tier_plan_request(["review_tier_plan_request"])
        CIRC_S5ReviewTierPlan_PlanReviewTier["PlanReviewTier [Pure]"]
        CIRC_S5ReviewTierPlan_EvaluateReviewDelegationGate["EvaluateReviewDelegationGate [Pure]"]
        CIRC_S5ReviewTierPlan_OUT_review_tier_plan_decision(["review_tier_plan_decision"])
        CIRC_S5ReviewTierPlan_IN_review_tier_plan_request -->|"review_tier_plan_request"| CIRC_S5ReviewTierPlan_PlanReviewTier
        CIRC_S5ReviewTierPlan_PlanReviewTier -->|"planned_review_tier"| CIRC_S5ReviewTierPlan_EvaluateReviewDelegationGate
        CIRC_S5ReviewTierPlan_EvaluateReviewDelegationGate -->|"review_tier_plan_decision"| CIRC_S5ReviewTierPlan_OUT_review_tier_plan_decision
    end
    subgraph CIRC_S5ExplicitSessionConclusionPlan["S5ExplicitSessionConclusionPlan (cold: ExplicitConclusionPlanContext<'a>)"]
        CIRC_S5ExplicitSessionConclusionPlan_IN_explicit_conclusion_plan(["explicit_conclusion_plan_request"])
        CIRC_S5ExplicitSessionConclusionPlan_AdjudicateExplicitSessionCh["AdjudicateExplicitSessionChatPurity [Pure]"]
        CIRC_S5ExplicitSessionConclusionPlan_SynthesizeExplicitConclusio["SynthesizeExplicitConclusionPayload [Pure]"]
        CIRC_S5ExplicitSessionConclusionPlan_OUT_explicit_conclusion_pla(["explicit_conclusion_plan"])
        CIRC_S5ExplicitSessionConclusionPlan_IN_explicit_conclusion_plan -->|"explicit_conclusion_plan_request"| CIRC_S5ExplicitSessionConclusionPlan_AdjudicateExplicitSessionCh
        CIRC_S5ExplicitSessionConclusionPlan_AdjudicateExplicitSessionCh -->|"adjudicated_conclusion_purity"| CIRC_S5ExplicitSessionConclusionPlan_SynthesizeExplicitConclusio
        CIRC_S5ExplicitSessionConclusionPlan_SynthesizeExplicitConclusio -->|"explicit_conclusion_plan"| CIRC_S5ExplicitSessionConclusionPlan_OUT_explicit_conclusion_pla
    end
    subgraph CIRC_S5TicketDeliveryAcceptancePlan["S5TicketDeliveryAcceptancePlan (cold: TicketAcceptancePlanContext<'a>)"]
        CIRC_S5TicketDeliveryAcceptancePlan_IN_ticket_acceptance_plan_re(["ticket_acceptance_plan_request"])
        CIRC_S5TicketDeliveryAcceptancePlan_ResolveTicketReviewPolicyAnd["ResolveTicketReviewPolicyAndOutcome [Pure]"]
        CIRC_S5TicketDeliveryAcceptancePlan_VerifyTicketAuthoritativeRec["VerifyTicketAuthoritativeReceipts [Pure]"]
        CIRC_S5TicketDeliveryAcceptancePlan_AdjudicateTicketEngineeringA["AdjudicateTicketEngineeringAcceptance [Pure]"]
        CIRC_S5TicketDeliveryAcceptancePlan_OUT_engineering_delivery_acc(["engineering_delivery_acceptance_verdict"])
        CIRC_S5TicketDeliveryAcceptancePlan_IN_ticket_acceptance_plan_re -->|"ticket_acceptance_plan_request"| CIRC_S5TicketDeliveryAcceptancePlan_ResolveTicketReviewPolicyAnd
        CIRC_S5TicketDeliveryAcceptancePlan_ResolveTicketReviewPolicyAnd -->|"resolved_ticket_policy_and_outcome"| CIRC_S5TicketDeliveryAcceptancePlan_VerifyTicketAuthoritativeRec
        CIRC_S5TicketDeliveryAcceptancePlan_VerifyTicketAuthoritativeRec -->|"verified_ticket_acceptance_input"| CIRC_S5TicketDeliveryAcceptancePlan_AdjudicateTicketEngineeringA
        CIRC_S5TicketDeliveryAcceptancePlan_AdjudicateTicketEngineeringA -->|"engineering_delivery_acceptance_verdict"| CIRC_S5TicketDeliveryAcceptancePlan_OUT_engineering_delivery_acc
    end
    subgraph CIRC_S5CascadeCloseChildrenPlan["S5CascadeCloseChildrenPlan (cold: CascadeCloseContext<'a>)"]
        CIRC_S5CascadeCloseChildrenPlan_IN_cascade_close_request(["cascade_close_request"])
        CIRC_S5CascadeCloseChildrenPlan_L0DagCascade["L0DagCascade [Pure]"]
        CIRC_S5CascadeCloseChildrenPlan_SimulateBottomUpCascadeSettlemen["SimulateBottomUpCascadeSettlement [Pure]"]
        CIRC_S5CascadeCloseChildrenPlan_OUT_cascade_close_plan(["cascade_close_plan"])
        CIRC_S5CascadeCloseChildrenPlan_IN_cascade_close_request -->|"cascade_close_request"| CIRC_S5CascadeCloseChildrenPlan_L0DagCascade
        CIRC_S5CascadeCloseChildrenPlan_L0DagCascade -->|"deepest_first_descendants"| CIRC_S5CascadeCloseChildrenPlan_SimulateBottomUpCascadeSettlemen
        CIRC_S5CascadeCloseChildrenPlan_SimulateBottomUpCascadeSettlemen -->|"cascade_close_plan"| CIRC_S5CascadeCloseChildrenPlan_OUT_cascade_close_plan
    end
    subgraph CIRC_S5StreamStepRoute["S5StreamStepRoute (cold: S5StreamStepRoutePolicyTable)"]
        CIRC_S5StreamStepRoute_IN_stream_step_route_request(["stream_step_route_request"])
        CIRC_S5StreamStepRoute_EvaluateTurnStepGuard["EvaluateTurnStepGuard [Pure]"]
        CIRC_S5StreamStepRoute_RouteBackendOrModelStep["RouteBackendOrModelStep [Pure]"]
        CIRC_S5StreamStepRoute_OUT_admitted_stream_step_route(["admitted_stream_step_route"])
        CIRC_S5StreamStepRoute_IN_stream_step_route_request -->|"stream_step_route_request"| CIRC_S5StreamStepRoute_EvaluateTurnStepGuard
        CIRC_S5StreamStepRoute_EvaluateTurnStepGuard -->|"guarded_turn_step"| CIRC_S5StreamStepRoute_RouteBackendOrModelStep
        CIRC_S5StreamStepRoute_RouteBackendOrModelStep -->|"admitted_stream_step_route"| CIRC_S5StreamStepRoute_OUT_admitted_stream_step_route
    end
    subgraph CIRC_S5TaskPathReviewTierPlan["S5TaskPathReviewTierPlan (cold: S5ReviewTierPlanPolicyTable)"]
        CIRC_S5TaskPathReviewTierPlan_IN_task_path_review_tier_request(["task_path_review_tier_request"])
        CIRC_S5TaskPathReviewTierPlan_CollectTaskPathReviewFacts["CollectTaskPathReviewFacts [Pure]"]
        CIRC_S5TaskPathReviewTierPlan_DecideTaskPathReviewTier["DecideTaskPathReviewTier [Pure]"]
        CIRC_S5TaskPathReviewTierPlan_OUT_task_path_review_tier_decision(["task_path_review_tier_decision"])
        CIRC_S5TaskPathReviewTierPlan_IN_task_path_review_tier_request -->|"task_path_review_tier_request"| CIRC_S5TaskPathReviewTierPlan_CollectTaskPathReviewFacts
        CIRC_S5TaskPathReviewTierPlan_CollectTaskPathReviewFacts -->|"task_path_review_tier_facts"| CIRC_S5TaskPathReviewTierPlan_DecideTaskPathReviewTier
        CIRC_S5TaskPathReviewTierPlan_DecideTaskPathReviewTier -->|"task_path_review_tier_decision"| CIRC_S5TaskPathReviewTierPlan_OUT_task_path_review_tier_decision
    end
    subgraph CIRC_S5ToolExecGate["S5ToolExecGate (cold: S5ToolExecGatePolicyTable)"]
        CIRC_S5ToolExecGate_IN_tool_exec_gate_request(["tool_exec_gate_request"])
        CIRC_S5ToolExecGate_AssembleEffectiveSandbox["AssembleEffectiveSandbox [Pure]"]
        CIRC_S5ToolExecGate_FilterAuthorizedToolCalls["FilterAuthorizedToolCalls [Pure]"]
        CIRC_S5ToolExecGate_PlanToolBatchExecution["PlanToolBatchExecution [Pure]"]
        CIRC_S5ToolExecGate_OUT_admitted_tool_batch(["admitted_tool_batch"])
        CIRC_S5ToolExecGate_IN_tool_exec_gate_request -->|"tool_exec_gate_request"| CIRC_S5ToolExecGate_AssembleEffectiveSandbox
        CIRC_S5ToolExecGate_AssembleEffectiveSandbox -->|"assembled_sandbox_context"| CIRC_S5ToolExecGate_FilterAuthorizedToolCalls
        CIRC_S5ToolExecGate_FilterAuthorizedToolCalls -->|"filtered_tool_calls"| CIRC_S5ToolExecGate_PlanToolBatchExecution
        CIRC_S5ToolExecGate_PlanToolBatchExecution -->|"admitted_tool_batch"| CIRC_S5ToolExecGate_OUT_admitted_tool_batch
    end
    subgraph CIRC_S6ApprovalResolutionPlan["S6ApprovalResolutionPlan (cold: S6ApprovalResolutionPolicyTable)"]
        CIRC_S6ApprovalResolutionPlan_IN_approval_resolution_request(["approval_resolution_request"])
        CIRC_S6ApprovalResolutionPlan_L0FsmGuard["L0FsmGuard [Pure]"]
        CIRC_S6ApprovalResolutionPlan_AdjudicateApprovalDisposition["AdjudicateApprovalDisposition [Pure]"]
        CIRC_S6ApprovalResolutionPlan_SynthesizeApprovalExecutionPlan["SynthesizeApprovalExecutionPlan [Pure]"]
        CIRC_S6ApprovalResolutionPlan_OUT_admitted_approval_resolution_p(["admitted_approval_resolution_plan"])
        CIRC_S6ApprovalResolutionPlan_IN_approval_resolution_request -->|"approval_resolution_request"| CIRC_S6ApprovalResolutionPlan_L0FsmGuard
        CIRC_S6ApprovalResolutionPlan_L0FsmGuard -->|"validated_approval_resolution"| CIRC_S6ApprovalResolutionPlan_AdjudicateApprovalDisposition
        CIRC_S6ApprovalResolutionPlan_AdjudicateApprovalDisposition -->|"adjudicated_approval_resolution"| CIRC_S6ApprovalResolutionPlan_SynthesizeApprovalExecutionPlan
        CIRC_S6ApprovalResolutionPlan_SynthesizeApprovalExecutionPlan -->|"admitted_approval_resolution_plan"| CIRC_S6ApprovalResolutionPlan_OUT_admitted_approval_resolution_p
    end
    subgraph CIRC_S6ChatIntakeRoute["S6ChatIntakeRoute (cold: ChatIntakeContext)"]
        CIRC_S6ChatIntakeRoute_IN_chat_intake_route_request(["chat_intake_route_request"])
        CIRC_S6ChatIntakeRoute_ValidateChatIntakeInput["ValidateChatIntakeInput [Pure]"]
        CIRC_S6ChatIntakeRoute_AdjudicateChatIntakeDispatch["AdjudicateChatIntakeDispatch [Pure]"]
        CIRC_S6ChatIntakeRoute_OUT_admitted_chat_intake_route(["admitted_chat_intake_route"])
        CIRC_S6ChatIntakeRoute_IN_chat_intake_route_request -->|"chat_intake_route_request"| CIRC_S6ChatIntakeRoute_ValidateChatIntakeInput
        CIRC_S6ChatIntakeRoute_ValidateChatIntakeInput -->|"validated_chat_intake"| CIRC_S6ChatIntakeRoute_AdjudicateChatIntakeDispatch
        CIRC_S6ChatIntakeRoute_AdjudicateChatIntakeDispatch -->|"admitted_chat_intake_route"| CIRC_S6ChatIntakeRoute_OUT_admitted_chat_intake_route
    end
    subgraph CIRC_S6EscalationTriage["S6EscalationTriage (cold: EscalationTriageContext<'a>)"]
        CIRC_S6EscalationTriage_IN_escalation_triage_request(["escalation_triage_request"])
        CIRC_S6EscalationTriage_ValidateEscalationTransition["ValidateEscalationTransition [Pure]"]
        CIRC_S6EscalationTriage_ResolveApproverAndOptions["ResolveApproverAndOptions [Pure]"]
        CIRC_S6EscalationTriage_BuildPendingApprovalPlan["BuildPendingApprovalPlan [Pure]"]
        CIRC_S6EscalationTriage_OUT_admitted_escalation_triage(["admitted_escalation_triage"])
        CIRC_S6EscalationTriage_IN_escalation_triage_request -->|"escalation_triage_request"| CIRC_S6EscalationTriage_ValidateEscalationTransition
        CIRC_S6EscalationTriage_ValidateEscalationTransition -->|"validated_escalation_transition"| CIRC_S6EscalationTriage_ResolveApproverAndOptions
        CIRC_S6EscalationTriage_ResolveApproverAndOptions -->|"resolved_approver_and_options"| CIRC_S6EscalationTriage_BuildPendingApprovalPlan
        CIRC_S6EscalationTriage_BuildPendingApprovalPlan -->|"admitted_escalation_triage"| CIRC_S6EscalationTriage_OUT_admitted_escalation_triage
    end
    subgraph CIRC_S6InboxIntake["S6InboxIntake (cold: S6InboxIntakePolicyTable)"]
        CIRC_S6InboxIntake_IN_inbox_intake_request(["inbox_intake_request"])
        CIRC_S6InboxIntake_ValidateInboxTarget["ValidateInboxTarget [Pure]"]
        CIRC_S6InboxIntake_AdjudicateInboxIntake["AdjudicateInboxIntake [Pure]"]
        CIRC_S6InboxIntake_OUT_admitted_inbox_intake(["admitted_inbox_intake"])
        CIRC_S6InboxIntake_IN_inbox_intake_request -->|"inbox_intake_request"| CIRC_S6InboxIntake_ValidateInboxTarget
        CIRC_S6InboxIntake_ValidateInboxTarget -->|"validated_inbox_target"| CIRC_S6InboxIntake_AdjudicateInboxIntake
        CIRC_S6InboxIntake_AdjudicateInboxIntake -->|"admitted_inbox_intake"| CIRC_S6InboxIntake_OUT_admitted_inbox_intake
    end
    subgraph CIRC_S6IntakeSettlement["S6IntakeSettlement (cold: IntakeSettlementContext<'a>)"]
        CIRC_S6IntakeSettlement_IN_intake_settlement_request(["intake_settlement_request"])
        CIRC_S6IntakeSettlement_AuthorizeIntakeSettlement["AuthorizeIntakeSettlement [Pure]"]
        CIRC_S6IntakeSettlement_BuildIntakeSettlementPlan["BuildIntakeSettlementPlan [Pure]"]
        CIRC_S6IntakeSettlement_OUT_admitted_intake_settlement(["admitted_intake_settlement"])
        CIRC_S6IntakeSettlement_IN_intake_settlement_request -->|"intake_settlement_request"| CIRC_S6IntakeSettlement_AuthorizeIntakeSettlement
        CIRC_S6IntakeSettlement_AuthorizeIntakeSettlement -->|"authorized_intake_settlement"| CIRC_S6IntakeSettlement_BuildIntakeSettlementPlan
        CIRC_S6IntakeSettlement_BuildIntakeSettlementPlan -->|"admitted_intake_settlement"| CIRC_S6IntakeSettlement_OUT_admitted_intake_settlement
    end
    subgraph CIRC_S7BootRecoveryPlan["S7BootRecoveryPlan (cold: BootRecoveryContext<'a>)"]
        CIRC_S7BootRecoveryPlan_IN_boot_recovery_plan_request(["boot_recovery_plan_request"])
        CIRC_S7BootRecoveryPlan_ValidateBootRecoveryRequest["ValidateBootRecoveryRequest [Pure]"]
        CIRC_S7BootRecoveryPlan_PlanBootRecovery["PlanBootRecovery [Pure]"]
        CIRC_S7BootRecoveryPlan_OUT_admitted_boot_recovery_plan(["admitted_boot_recovery_plan"])
        CIRC_S7BootRecoveryPlan_IN_boot_recovery_plan_request -->|"boot_recovery_plan_request"| CIRC_S7BootRecoveryPlan_ValidateBootRecoveryRequest
        CIRC_S7BootRecoveryPlan_ValidateBootRecoveryRequest -->|"validated_boot_recovery_request"| CIRC_S7BootRecoveryPlan_PlanBootRecovery
        CIRC_S7BootRecoveryPlan_PlanBootRecovery -->|"admitted_boot_recovery_plan"| CIRC_S7BootRecoveryPlan_OUT_admitted_boot_recovery_plan
    end
    subgraph CIRC_S7PatrolIngest["S7PatrolIngest (cold: S7PatrolIngestPolicyTable)"]
        CIRC_S7PatrolIngest_IN_patrol_event_ingest_request(["patrol_event_ingest_request"])
        CIRC_S7PatrolIngest_ValidatePatrolEventInput["ValidatePatrolEventInput [Pure]"]
        CIRC_S7PatrolIngest_AdjudicatePatrolSilenceAndDiff["AdjudicatePatrolSilenceAndDiff [Pure]"]
        CIRC_S7PatrolIngest_OUT_admitted_patrol_event(["admitted_patrol_event"])
        CIRC_S7PatrolIngest_IN_patrol_event_ingest_request -->|"patrol_event_ingest_request"| CIRC_S7PatrolIngest_ValidatePatrolEventInput
        CIRC_S7PatrolIngest_ValidatePatrolEventInput -->|"validated_patrol_event_input"| CIRC_S7PatrolIngest_AdjudicatePatrolSilenceAndDiff
        CIRC_S7PatrolIngest_AdjudicatePatrolSilenceAndDiff -->|"admitted_patrol_event"| CIRC_S7PatrolIngest_OUT_admitted_patrol_event
    end
    subgraph CIRC_S7ActiveStallSweepPlan["S7ActiveStallSweepPlan (cold: ActiveStallSweepContext<'a>)"]
        CIRC_S7ActiveStallSweepPlan_IN_stall_sweep_req(["stall_sweep_req"])
        CIRC_S7ActiveStallSweepPlan_L0ThresholdFold["L0ThresholdFold [Pure]"]
        CIRC_S7ActiveStallSweepPlan_AdjudicateStallRestartCandidates["AdjudicateStallRestartCandidates [Pure]"]
        CIRC_S7ActiveStallSweepPlan_OUT_stall_restart_plans(["stall_restart_plans"])
        CIRC_S7ActiveStallSweepPlan_IN_stall_sweep_req -->|"stall_sweep_req"| CIRC_S7ActiveStallSweepPlan_L0ThresholdFold
        CIRC_S7ActiveStallSweepPlan_L0ThresholdFold -->|"eligible_samples"| CIRC_S7ActiveStallSweepPlan_AdjudicateStallRestartCandidates
        CIRC_S7ActiveStallSweepPlan_AdjudicateStallRestartCandidates -->|"stall_restart_plans"| CIRC_S7ActiveStallSweepPlan_OUT_stall_restart_plans
    end
    subgraph CIRC_S7UsageTelemetryAggregation["S7UsageTelemetryAggregation (cold: UsageTelemetryPlanContext<'a>)"]
        CIRC_S7UsageTelemetryAggregation_IN_usage_telemetry_plan_request(["usage_telemetry_plan_request"])
        CIRC_S7UsageTelemetryAggregation_FoldDimensionalUsageBuckets["FoldDimensionalUsageBuckets [Pure]"]
        CIRC_S7UsageTelemetryAggregation_DetectCacheBaselineAndBucketAno["DetectCacheBaselineAndBucketAnomalies [Pure]"]
        CIRC_S7UsageTelemetryAggregation_AttributeCacheDropRootCauses["AttributeCacheDropRootCauses [Pure]"]
        CIRC_S7UsageTelemetryAggregation_OUT_usage_stats_report(["usage_stats_report"])
        CIRC_S7UsageTelemetryAggregation_IN_usage_telemetry_plan_request -->|"usage_telemetry_plan_request"| CIRC_S7UsageTelemetryAggregation_FoldDimensionalUsageBuckets
        CIRC_S7UsageTelemetryAggregation_FoldDimensionalUsageBuckets -->|"folded_usage_dimensions"| CIRC_S7UsageTelemetryAggregation_DetectCacheBaselineAndBucketAno
        CIRC_S7UsageTelemetryAggregation_DetectCacheBaselineAndBucketAno -->|"unattributed_anomaly_bundle"| CIRC_S7UsageTelemetryAggregation_AttributeCacheDropRootCauses
        CIRC_S7UsageTelemetryAggregation_AttributeCacheDropRootCauses -->|"usage_stats_report"| CIRC_S7UsageTelemetryAggregation_OUT_usage_stats_report
    end
    subgraph CIRC_S8MemorySettlement["S8MemorySettlement (cold: S8MemorySettlementPolicyTable)"]
        CIRC_S8MemorySettlement_IN_memory_settlement_request(["memory_settlement_request"])
        CIRC_S8MemorySettlement_ValidateMemoryApprovalTransition["ValidateMemoryApprovalTransition [Pure]"]
        CIRC_S8MemorySettlement_ResolveMemorySettlementPlan["ResolveMemorySettlementPlan [Pure]"]
        CIRC_S8MemorySettlement_OUT_admitted_memory_settlement(["admitted_memory_settlement"])
        CIRC_S8MemorySettlement_IN_memory_settlement_request -->|"memory_settlement_request"| CIRC_S8MemorySettlement_ValidateMemoryApprovalTransition
        CIRC_S8MemorySettlement_ValidateMemoryApprovalTransition -->|"validated_memory_settlement"| CIRC_S8MemorySettlement_ResolveMemorySettlementPlan
        CIRC_S8MemorySettlement_ResolveMemorySettlementPlan -->|"admitted_memory_settlement"| CIRC_S8MemorySettlement_OUT_admitted_memory_settlement
    end
    subgraph CIRC_S8DesignAdmission["S8DesignAdmission (cold: S8DesignAdmissionPolicyTable)"]
        CIRC_S8DesignAdmission_IN_design_admission_request(["design_admission_request"])
        CIRC_S8DesignAdmission_ValidateDesignScope["ValidateDesignScope [Pure]"]
        CIRC_S8DesignAdmission_AdjudicateDesignTransition["AdjudicateDesignTransition [Pure]"]
        CIRC_S8DesignAdmission_OUT_admitted_design_transition(["admitted_design_transition"])
        CIRC_S8DesignAdmission_IN_design_admission_request -->|"design_admission_request"| CIRC_S8DesignAdmission_ValidateDesignScope
        CIRC_S8DesignAdmission_ValidateDesignScope -->|"validated_design_scope"| CIRC_S8DesignAdmission_AdjudicateDesignTransition
        CIRC_S8DesignAdmission_AdjudicateDesignTransition -->|"admitted_design_transition"| CIRC_S8DesignAdmission_OUT_admitted_design_transition
    end
    subgraph CIRC_S8DesignDeliverablePlan["S8DesignDeliverablePlan (cold: DesignDeliverableContext<'a>)"]
        CIRC_S8DesignDeliverablePlan_IN_design_deliverable_plan_request(["design_deliverable_plan_request"])
        CIRC_S8DesignDeliverablePlan_ResolveDesignDraftAndScope["ResolveDesignDraftAndScope [Pure]"]
        CIRC_S8DesignDeliverablePlan_SynthesizeDesignDeliverablePlan["SynthesizeDesignDeliverablePlan [Pure]"]
        CIRC_S8DesignDeliverablePlan_OUT_admitted_design_deliverable_pla(["admitted_design_deliverable_plan"])
        CIRC_S8DesignDeliverablePlan_IN_design_deliverable_plan_request -->|"design_deliverable_plan_request"| CIRC_S8DesignDeliverablePlan_ResolveDesignDraftAndScope
        CIRC_S8DesignDeliverablePlan_ResolveDesignDraftAndScope -->|"validated_design_deliverable_draft"| CIRC_S8DesignDeliverablePlan_SynthesizeDesignDeliverablePlan
        CIRC_S8DesignDeliverablePlan_SynthesizeDesignDeliverablePlan -->|"admitted_design_deliverable_plan"| CIRC_S8DesignDeliverablePlan_OUT_admitted_design_deliverable_pla
    end
    subgraph CIRC_S8DesignRoundSettlement["S8DesignRoundSettlement (cold: DesignRoundSettlementContext<'a>)"]
        CIRC_S8DesignRoundSettlement_IN_design_round_settlement_request(["design_round_settlement_request"])
        CIRC_S8DesignRoundSettlement_EvaluateDesignRoundReviews["EvaluateDesignRoundReviews [Pure]"]
        CIRC_S8DesignRoundSettlement_AdjudicateDesignRoundNextStep["AdjudicateDesignRoundNextStep [Pure]"]
        CIRC_S8DesignRoundSettlement_OUT_admitted_design_round_outcome(["admitted_design_round_outcome"])
        CIRC_S8DesignRoundSettlement_IN_design_round_settlement_request -->|"design_round_settlement_request"| CIRC_S8DesignRoundSettlement_EvaluateDesignRoundReviews
        CIRC_S8DesignRoundSettlement_EvaluateDesignRoundReviews -->|"evaluated_design_round_reviews"| CIRC_S8DesignRoundSettlement_AdjudicateDesignRoundNextStep
        CIRC_S8DesignRoundSettlement_AdjudicateDesignRoundNextStep -->|"admitted_design_round_outcome"| CIRC_S8DesignRoundSettlement_OUT_admitted_design_round_outcome
    end
    subgraph CIRC_S8MemoryCurationActivationPlan["S8MemoryCurationActivationPlan (cold: MemoryCurationActivationContext<'a>)"]
        CIRC_S8MemoryCurationActivationPlan_IN_memory_curation_activatio(["memory_curation_activation_request"])
        CIRC_S8MemoryCurationActivationPlan_EvaluateClosedTaskCurationTr["EvaluateClosedTaskCurationTrigger [Pure]"]
        CIRC_S8MemoryCurationActivationPlan_SynthesizeMemoryAuditInboxAn["SynthesizeMemoryAuditInboxAndTaskPlan [Pure]"]
        CIRC_S8MemoryCurationActivationPlan_OUT_memory_curation_activati(["memory_curation_activation_plan"])
        CIRC_S8MemoryCurationActivationPlan_IN_memory_curation_activatio -->|"memory_curation_activation_request"| CIRC_S8MemoryCurationActivationPlan_EvaluateClosedTaskCurationTr
        CIRC_S8MemoryCurationActivationPlan_EvaluateClosedTaskCurationTr -->|"evaluated_curation_trigger"| CIRC_S8MemoryCurationActivationPlan_SynthesizeMemoryAuditInboxAn
        CIRC_S8MemoryCurationActivationPlan_SynthesizeMemoryAuditInboxAn -->|"memory_curation_activation_plan"| CIRC_S8MemoryCurationActivationPlan_OUT_memory_curation_activati
    end
    subgraph CIRC_S8PendingMemoryProjectionAndReviewPlan["S8PendingMemoryProjectionAndReviewPlan (cold: PendingMemoryProjectionContext<'a>)"]
        CIRC_S8PendingMemoryProjectionAndReviewPlan_IN_pending_memory_pr(["pending_memory_projection_request"])
        CIRC_S8PendingMemoryProjectionAndReviewPlan_L0FilterProjection["L0FilterProjection [Pure]"]
        CIRC_S8PendingMemoryProjectionAndReviewPlan_ProjectPendingMemory["ProjectPendingMemoryViews [Pure]"]
        CIRC_S8PendingMemoryProjectionAndReviewPlan_OUT_pending_memory_p(["pending_memory_projection_output"])
        CIRC_S8PendingMemoryProjectionAndReviewPlan_IN_pending_memory_pr -->|"pending_memory_projection_request"| CIRC_S8PendingMemoryProjectionAndReviewPlan_L0FilterProjection
        CIRC_S8PendingMemoryProjectionAndReviewPlan_L0FilterProjection -->|"filtered_pending_memories"| CIRC_S8PendingMemoryProjectionAndReviewPlan_ProjectPendingMemory
        CIRC_S8PendingMemoryProjectionAndReviewPlan_ProjectPendingMemory -->|"pending_memory_projection_output"| CIRC_S8PendingMemoryProjectionAndReviewPlan_OUT_pending_memory_p
    end
    subgraph CIRC_S9QqbotInbound["S9QqbotInbound (cold: S9QqbotInboundContext<'a>)"]
        CIRC_S9QqbotInbound_IN_qqbot_inbound_request(["qqbot_inbound_request"])
        CIRC_S9QqbotInbound_ValidateQqbotInboundPayload["ValidateQqbotInboundPayload [Pure]"]
        CIRC_S9QqbotInbound_ResolveQqbotInboundRoute["ResolveQqbotInboundRoute [Pure]"]
        CIRC_S9QqbotInbound_OUT_admitted_qqbot_inbound(["admitted_qqbot_inbound"])
        CIRC_S9QqbotInbound_IN_qqbot_inbound_request -->|"qqbot_inbound_request"| CIRC_S9QqbotInbound_ValidateQqbotInboundPayload
        CIRC_S9QqbotInbound_ValidateQqbotInboundPayload -->|"validated_qqbot_inbound"| CIRC_S9QqbotInbound_ResolveQqbotInboundRoute
        CIRC_S9QqbotInbound_ResolveQqbotInboundRoute -->|"admitted_qqbot_inbound"| CIRC_S9QqbotInbound_OUT_admitted_qqbot_inbound
    end
    subgraph CIRC_S9ClusterRoute["S9ClusterRoute (cold: S9ClusterRoutePolicyTable)"]
        CIRC_S9ClusterRoute_IN_cluster_route_request(["cluster_route_request"])
        CIRC_S9ClusterRoute_ValidateClusterTarget["ValidateClusterTarget [Pure]"]
        CIRC_S9ClusterRoute_AdjudicateClusterDispatch["AdjudicateClusterDispatch [Pure]"]
        CIRC_S9ClusterRoute_OUT_admitted_cluster_route(["admitted_cluster_route"])
        CIRC_S9ClusterRoute_IN_cluster_route_request -->|"cluster_route_request"| CIRC_S9ClusterRoute_ValidateClusterTarget
        CIRC_S9ClusterRoute_ValidateClusterTarget -->|"validated_cluster_target"| CIRC_S9ClusterRoute_AdjudicateClusterDispatch
        CIRC_S9ClusterRoute_AdjudicateClusterDispatch -->|"admitted_cluster_route"| CIRC_S9ClusterRoute_OUT_admitted_cluster_route
    end
    subgraph CIRC_S9BrowserOpPlan["S9BrowserOpPlan (cold: S9BrowserOpPolicyTable)"]
        CIRC_S9BrowserOpPlan_IN_browser_op_plan_request(["browser_op_plan_request"])
        CIRC_S9BrowserOpPlan_NormalizeBrowserOpRequest["NormalizeBrowserOpRequest [Pure]"]
        CIRC_S9BrowserOpPlan_ResolveBrowserBackend["ResolveBrowserBackend [Pure]"]
        CIRC_S9BrowserOpPlan_OUT_browser_op_plan(["browser_op_plan"])
        CIRC_S9BrowserOpPlan_IN_browser_op_plan_request -->|"browser_op_plan_request"| CIRC_S9BrowserOpPlan_NormalizeBrowserOpRequest
        CIRC_S9BrowserOpPlan_NormalizeBrowserOpRequest -->|"validated_browser_op_request"| CIRC_S9BrowserOpPlan_ResolveBrowserBackend
        CIRC_S9BrowserOpPlan_ResolveBrowserBackend -->|"browser_op_plan"| CIRC_S9BrowserOpPlan_OUT_browser_op_plan
    end
    subgraph CIRC_S9BrowserTakeoverPlan["S9BrowserTakeoverPlan (cold: S9BrowserTakeoverPolicyTable)"]
        CIRC_S9BrowserTakeoverPlan_IN_browser_takeover_plan_request(["browser_takeover_plan_request"])
        CIRC_S9BrowserTakeoverPlan_ValidateBrowserTakeoverIntent["ValidateBrowserTakeoverIntent [Pure]"]
        CIRC_S9BrowserTakeoverPlan_PlanBrowserTakeoverTransition["PlanBrowserTakeoverTransition [Pure]"]
        CIRC_S9BrowserTakeoverPlan_OUT_browser_takeover_plan(["browser_takeover_plan"])
        CIRC_S9BrowserTakeoverPlan_IN_browser_takeover_plan_request -->|"browser_takeover_plan_request"| CIRC_S9BrowserTakeoverPlan_ValidateBrowserTakeoverIntent
        CIRC_S9BrowserTakeoverPlan_ValidateBrowserTakeoverIntent -->|"validated_browser_takeover"| CIRC_S9BrowserTakeoverPlan_PlanBrowserTakeoverTransition
        CIRC_S9BrowserTakeoverPlan_PlanBrowserTakeoverTransition -->|"browser_takeover_plan"| CIRC_S9BrowserTakeoverPlan_OUT_browser_takeover_plan
    end
    subgraph CIRC_UiV2AppShellCircuit["UiV2AppShellCircuit (cold: UiV2ChipPolicyTable)"]
        CIRC_UiV2AppShellCircuit_IN_ui_v2_store_ref(["ui_v2_store_ref"])
        CIRC_UiV2AppShellCircuit_ui_l0_view_guard["ui_l0_view_guard [Pure]"]
        CIRC_UiV2AppShellCircuit_AssembleAppShellSlots["AssembleAppShellSlots [Pure]"]
        CIRC_UiV2AppShellCircuit_ui_l0_dom_projection["ui_l0_dom_projection [Pure]"]
        CIRC_UiV2AppShellCircuit_OUT_app_shell_html(["app_shell_html"])
        CIRC_UiV2AppShellCircuit_IN_ui_v2_store_ref -->|"ui_v2_store_ref"| CIRC_UiV2AppShellCircuit_ui_l0_view_guard
        CIRC_UiV2AppShellCircuit_ui_l0_view_guard -->|"shell_layout_plan"| CIRC_UiV2AppShellCircuit_AssembleAppShellSlots
        CIRC_UiV2AppShellCircuit_AssembleAppShellSlots -->|"assembled_shell_slots"| CIRC_UiV2AppShellCircuit_ui_l0_dom_projection
        CIRC_UiV2AppShellCircuit_ui_l0_dom_projection -->|"app_shell_html"| CIRC_UiV2AppShellCircuit_OUT_app_shell_html
    end
    subgraph CIRC_UiV2BorderlessStreamCircuit["UiV2BorderlessStreamCircuit (cold: UiV2ChipPolicyTable)"]
        CIRC_UiV2BorderlessStreamCircuit_IN_ui_v2_store_ref(["ui_v2_store_ref"])
        CIRC_UiV2BorderlessStreamCircuit_ui_l0_view_guard["ui_l0_view_guard [Pure]"]
        CIRC_UiV2BorderlessStreamCircuit_ui_l0_dom_projection["ui_l0_dom_projection [Pure]"]
        CIRC_UiV2BorderlessStreamCircuit_OUT_borderless_stream_html(["borderless_stream_html"])
        CIRC_UiV2BorderlessStreamCircuit_IN_ui_v2_store_ref -->|"ui_v2_store_ref"| CIRC_UiV2BorderlessStreamCircuit_ui_l0_view_guard
        CIRC_UiV2BorderlessStreamCircuit_ui_l0_view_guard -->|"stream_canvas_vm"| CIRC_UiV2BorderlessStreamCircuit_ui_l0_dom_projection
        CIRC_UiV2BorderlessStreamCircuit_ui_l0_dom_projection -->|"borderless_stream_html"| CIRC_UiV2BorderlessStreamCircuit_OUT_borderless_stream_html
    end
    subgraph CIRC_UiV2CeoPulseCkptCircuit["UiV2CeoPulseCkptCircuit (cold: UiV2ChipPolicyTable)"]
        CIRC_UiV2CeoPulseCkptCircuit_IN_ui_v2_store_ref(["ui_v2_store_ref"])
        CIRC_UiV2CeoPulseCkptCircuit_ui_l0_view_guard["ui_l0_view_guard [Pure]"]
        CIRC_UiV2CeoPulseCkptCircuit_ui_l0_dom_projection["ui_l0_dom_projection [Pure]"]
        CIRC_UiV2CeoPulseCkptCircuit_OUT_ceo_pulse_html(["ceo_pulse_html"])
        CIRC_UiV2CeoPulseCkptCircuit_IN_ui_v2_store_ref -->|"ui_v2_store_ref"| CIRC_UiV2CeoPulseCkptCircuit_ui_l0_view_guard
        CIRC_UiV2CeoPulseCkptCircuit_ui_l0_view_guard -->|"ceo_pulse_vm"| CIRC_UiV2CeoPulseCkptCircuit_ui_l0_dom_projection
        CIRC_UiV2CeoPulseCkptCircuit_ui_l0_dom_projection -->|"ceo_pulse_html"| CIRC_UiV2CeoPulseCkptCircuit_OUT_ceo_pulse_html
    end
    subgraph CIRC_UiV2ComposerInjectCircuit["UiV2ComposerInjectCircuit (cold: UiV2ChipPolicyTable)"]
        CIRC_UiV2ComposerInjectCircuit_IN_composer_surface_req(["composer_surface_req"])
        CIRC_UiV2ComposerInjectCircuit_ui_l0_view_guard["ui_l0_view_guard [Pure]"]
        CIRC_UiV2ComposerInjectCircuit_ui_l0_dom_projection["ui_l0_dom_projection [Pure]"]
        CIRC_UiV2ComposerInjectCircuit_OUT_composer_surface_html(["composer_surface_html"])
        CIRC_UiV2ComposerInjectCircuit_IN_composer_surface_req -->|"composer_surface_req"| CIRC_UiV2ComposerInjectCircuit_ui_l0_view_guard
        CIRC_UiV2ComposerInjectCircuit_ui_l0_view_guard -->|"composer_surface_vm"| CIRC_UiV2ComposerInjectCircuit_ui_l0_dom_projection
        CIRC_UiV2ComposerInjectCircuit_ui_l0_dom_projection -->|"composer_surface_html"| CIRC_UiV2ComposerInjectCircuit_OUT_composer_surface_html
    end
    subgraph CIRC_UiV2DualLayerSettingsCircuit["UiV2DualLayerSettingsCircuit (cold: UiV2ChipPolicyTable)"]
        CIRC_UiV2DualLayerSettingsCircuit_IN_ui_v2_store_ref(["ui_v2_store_ref"])
        CIRC_UiV2DualLayerSettingsCircuit_ui_l0_view_guard["ui_l0_view_guard [Pure]"]
        CIRC_UiV2DualLayerSettingsCircuit_ui_l0_dom_projection["ui_l0_dom_projection [Pure]"]
        CIRC_UiV2DualLayerSettingsCircuit_OUT_dual_settings_html(["dual_settings_html"])
        CIRC_UiV2DualLayerSettingsCircuit_IN_ui_v2_store_ref -->|"ui_v2_store_ref"| CIRC_UiV2DualLayerSettingsCircuit_ui_l0_view_guard
        CIRC_UiV2DualLayerSettingsCircuit_ui_l0_view_guard -->|"dual_settings_vm"| CIRC_UiV2DualLayerSettingsCircuit_ui_l0_dom_projection
        CIRC_UiV2DualLayerSettingsCircuit_ui_l0_dom_projection -->|"dual_settings_html"| CIRC_UiV2DualLayerSettingsCircuit_OUT_dual_settings_html
    end
    subgraph CIRC_UiV2ProjectGlobalPanelsCircuit["UiV2ProjectGlobalPanelsCircuit (cold: UiV2ChipPolicyTable)"]
        CIRC_UiV2ProjectGlobalPanelsCircuit_IN_ui_v2_store_ref(["ui_v2_store_ref"])
        CIRC_UiV2ProjectGlobalPanelsCircuit_ui_l0_view_guard["ui_l0_view_guard [Pure]"]
        CIRC_UiV2ProjectGlobalPanelsCircuit_ui_l0_dom_projection["ui_l0_dom_projection [Pure]"]
        CIRC_UiV2ProjectGlobalPanelsCircuit_OUT_project_panels_html(["project_panels_html"])
        CIRC_UiV2ProjectGlobalPanelsCircuit_IN_ui_v2_store_ref -->|"ui_v2_store_ref"| CIRC_UiV2ProjectGlobalPanelsCircuit_ui_l0_view_guard
        CIRC_UiV2ProjectGlobalPanelsCircuit_ui_l0_view_guard -->|"project_panels_vm"| CIRC_UiV2ProjectGlobalPanelsCircuit_ui_l0_dom_projection
        CIRC_UiV2ProjectGlobalPanelsCircuit_ui_l0_dom_projection -->|"project_panels_html"| CIRC_UiV2ProjectGlobalPanelsCircuit_OUT_project_panels_html
    end
    subgraph CIRC_UiV2SpaceIndexCircuit["UiV2SpaceIndexCircuit (cold: UiV2ChipPolicyTable)"]
        CIRC_UiV2SpaceIndexCircuit_IN_ui_v2_store_ref(["ui_v2_store_ref"])
        CIRC_UiV2SpaceIndexCircuit_ui_l0_view_guard["ui_l0_view_guard [Pure]"]
        CIRC_UiV2SpaceIndexCircuit_ui_l0_dom_projection["ui_l0_dom_projection [Pure]"]
        CIRC_UiV2SpaceIndexCircuit_OUT_space_index_html(["space_index_html"])
        CIRC_UiV2SpaceIndexCircuit_IN_ui_v2_store_ref -->|"ui_v2_store_ref"| CIRC_UiV2SpaceIndexCircuit_ui_l0_view_guard
        CIRC_UiV2SpaceIndexCircuit_ui_l0_view_guard -->|"space_index_vm"| CIRC_UiV2SpaceIndexCircuit_ui_l0_dom_projection
        CIRC_UiV2SpaceIndexCircuit_ui_l0_dom_projection -->|"space_index_html"| CIRC_UiV2SpaceIndexCircuit_OUT_space_index_html
    end
    subgraph CIRC_UiV2ActionBarCardChip["UiV2ActionBarCardChip (cold: UiV2ChipPolicyTable)"]
        CIRC_UiV2ActionBarCardChip_IN_action_bar_card_req(["action_bar_card_req"])
        CIRC_UiV2ActionBarCardChip_ui_l0_view_guard["ui_l0_view_guard [Pure]"]
        CIRC_UiV2ActionBarCardChip_ui_l0_dom_projection["ui_l0_dom_projection [Pure]"]
        CIRC_UiV2ActionBarCardChip_OUT_action_bar_card_html(["action_bar_card_html"])
        CIRC_UiV2ActionBarCardChip_IN_action_bar_card_req -->|"action_bar_card_req"| CIRC_UiV2ActionBarCardChip_ui_l0_view_guard
        CIRC_UiV2ActionBarCardChip_ui_l0_view_guard -->|"validated_action_bar_card"| CIRC_UiV2ActionBarCardChip_ui_l0_dom_projection
        CIRC_UiV2ActionBarCardChip_ui_l0_dom_projection -->|"action_bar_card_html"| CIRC_UiV2ActionBarCardChip_OUT_action_bar_card_html
    end
    subgraph CIRC_UiV2BatchTriageListChip["UiV2BatchTriageListChip (cold: UiV2ChipPolicyTable)"]
        CIRC_UiV2BatchTriageListChip_IN_batch_triage_req(["batch_triage_req"])
        CIRC_UiV2BatchTriageListChip_ui_l0_view_guard["ui_l0_view_guard [Pure]"]
        CIRC_UiV2BatchTriageListChip_ui_l0_dom_projection["ui_l0_dom_projection [Pure]"]
        CIRC_UiV2BatchTriageListChip_OUT_batch_triage_html(["batch_triage_html"])
        CIRC_UiV2BatchTriageListChip_IN_batch_triage_req -->|"batch_triage_req"| CIRC_UiV2BatchTriageListChip_ui_l0_view_guard
        CIRC_UiV2BatchTriageListChip_ui_l0_view_guard -->|"validated_batch_triage"| CIRC_UiV2BatchTriageListChip_ui_l0_dom_projection
        CIRC_UiV2BatchTriageListChip_ui_l0_dom_projection -->|"batch_triage_html"| CIRC_UiV2BatchTriageListChip_OUT_batch_triage_html
    end
    subgraph CIRC_UiV2BentoGridPickerChip["UiV2BentoGridPickerChip (cold: UiV2ChipPolicyTable)"]
        CIRC_UiV2BentoGridPickerChip_IN_bento_grid_req(["bento_grid_req"])
        CIRC_UiV2BentoGridPickerChip_ui_l0_view_guard["ui_l0_view_guard [Pure]"]
        CIRC_UiV2BentoGridPickerChip_ui_l0_dom_projection["ui_l0_dom_projection [Pure]"]
        CIRC_UiV2BentoGridPickerChip_OUT_bento_grid_html(["bento_grid_html"])
        CIRC_UiV2BentoGridPickerChip_IN_bento_grid_req -->|"bento_grid_req"| CIRC_UiV2BentoGridPickerChip_ui_l0_view_guard
        CIRC_UiV2BentoGridPickerChip_ui_l0_view_guard -->|"validated_bento_grid"| CIRC_UiV2BentoGridPickerChip_ui_l0_dom_projection
        CIRC_UiV2BentoGridPickerChip_ui_l0_dom_projection -->|"bento_grid_html"| CIRC_UiV2BentoGridPickerChip_OUT_bento_grid_html
    end
    subgraph CIRC_UiV2EndpointAccountChip["UiV2EndpointAccountChip (cold: UiV2ChipPolicyTable)"]
        CIRC_UiV2EndpointAccountChip_IN_endpoint_account_req(["endpoint_account_req"])
        CIRC_UiV2EndpointAccountChip_ui_l0_view_guard["ui_l0_view_guard [Pure]"]
        CIRC_UiV2EndpointAccountChip_ui_l0_dom_projection["ui_l0_dom_projection [Pure]"]
        CIRC_UiV2EndpointAccountChip_OUT_endpoint_account_html(["endpoint_account_html"])
        CIRC_UiV2EndpointAccountChip_IN_endpoint_account_req -->|"endpoint_account_req"| CIRC_UiV2EndpointAccountChip_ui_l0_view_guard
        CIRC_UiV2EndpointAccountChip_ui_l0_view_guard -->|"validated_endpoint_account"| CIRC_UiV2EndpointAccountChip_ui_l0_dom_projection
        CIRC_UiV2EndpointAccountChip_ui_l0_dom_projection -->|"endpoint_account_html"| CIRC_UiV2EndpointAccountChip_OUT_endpoint_account_html
    end
    subgraph CIRC_UiV2McpPickerChip["UiV2McpPickerChip (cold: UiV2ChipPolicyTable)"]
        CIRC_UiV2McpPickerChip_IN_mcp_picker_req(["mcp_picker_req"])
        CIRC_UiV2McpPickerChip_ui_l0_view_guard["ui_l0_view_guard [Pure]"]
        CIRC_UiV2McpPickerChip_ui_l0_dom_projection["ui_l0_dom_projection [Pure]"]
        CIRC_UiV2McpPickerChip_OUT_mcp_picker_html(["mcp_picker_html"])
        CIRC_UiV2McpPickerChip_IN_mcp_picker_req -->|"mcp_picker_req"| CIRC_UiV2McpPickerChip_ui_l0_view_guard
        CIRC_UiV2McpPickerChip_ui_l0_view_guard -->|"validated_mcp_picker"| CIRC_UiV2McpPickerChip_ui_l0_dom_projection
        CIRC_UiV2McpPickerChip_ui_l0_dom_projection -->|"mcp_picker_html"| CIRC_UiV2McpPickerChip_OUT_mcp_picker_html
    end
    subgraph CIRC_UiV2PillTabStripChip["UiV2PillTabStripChip (cold: UiV2ChipPolicyTable)"]
        CIRC_UiV2PillTabStripChip_IN_pill_tab_req(["pill_tab_req"])
        CIRC_UiV2PillTabStripChip_ui_l0_view_guard["ui_l0_view_guard [Pure]"]
        CIRC_UiV2PillTabStripChip_ui_l0_dom_projection["ui_l0_dom_projection [Pure]"]
        CIRC_UiV2PillTabStripChip_OUT_pill_tab_html(["pill_tab_html"])
        CIRC_UiV2PillTabStripChip_IN_pill_tab_req -->|"pill_tab_req"| CIRC_UiV2PillTabStripChip_ui_l0_view_guard
        CIRC_UiV2PillTabStripChip_ui_l0_view_guard -->|"validated_pill_tab"| CIRC_UiV2PillTabStripChip_ui_l0_dom_projection
        CIRC_UiV2PillTabStripChip_ui_l0_dom_projection -->|"pill_tab_html"| CIRC_UiV2PillTabStripChip_OUT_pill_tab_html
    end
    subgraph CIRC_UiV2PlanarGroupListChip["UiV2PlanarGroupListChip (cold: UiV2ChipPolicyTable)"]
        CIRC_UiV2PlanarGroupListChip_IN_planar_group_req(["planar_group_req"])
        CIRC_UiV2PlanarGroupListChip_ui_l0_view_guard["ui_l0_view_guard [Pure]"]
        CIRC_UiV2PlanarGroupListChip_ui_l0_dom_projection["ui_l0_dom_projection [Pure]"]
        CIRC_UiV2PlanarGroupListChip_OUT_planar_group_html(["planar_group_html"])
        CIRC_UiV2PlanarGroupListChip_IN_planar_group_req -->|"planar_group_req"| CIRC_UiV2PlanarGroupListChip_ui_l0_view_guard
        CIRC_UiV2PlanarGroupListChip_ui_l0_view_guard -->|"validated_planar_group"| CIRC_UiV2PlanarGroupListChip_ui_l0_dom_projection
        CIRC_UiV2PlanarGroupListChip_ui_l0_dom_projection -->|"planar_group_html"| CIRC_UiV2PlanarGroupListChip_OUT_planar_group_html
    end
    subgraph CIRC_UiV2PresentDeliverableChip["UiV2PresentDeliverableChip (cold: UiV2ChipPolicyTable)"]
        CIRC_UiV2PresentDeliverableChip_IN_present_deliverable_req(["present_deliverable_req"])
        CIRC_UiV2PresentDeliverableChip_ui_l0_view_guard["ui_l0_view_guard [Pure]"]
        CIRC_UiV2PresentDeliverableChip_ui_l0_dom_projection["ui_l0_dom_projection [Pure]"]
        CIRC_UiV2PresentDeliverableChip_OUT_present_deliverable_html(["present_deliverable_html"])
        CIRC_UiV2PresentDeliverableChip_IN_present_deliverable_req -->|"present_deliverable_req"| CIRC_UiV2PresentDeliverableChip_ui_l0_view_guard
        CIRC_UiV2PresentDeliverableChip_ui_l0_view_guard -->|"validated_present_deliverable"| CIRC_UiV2PresentDeliverableChip_ui_l0_dom_projection
        CIRC_UiV2PresentDeliverableChip_ui_l0_dom_projection -->|"present_deliverable_html"| CIRC_UiV2PresentDeliverableChip_OUT_present_deliverable_html
    end
    subgraph CIRC_UiV2ProviderModelPickerChip["UiV2ProviderModelPickerChip (cold: UiV2ChipPolicyTable)"]
        CIRC_UiV2ProviderModelPickerChip_IN_provider_picker_req(["provider_picker_req"])
        CIRC_UiV2ProviderModelPickerChip_ui_l0_view_guard["ui_l0_view_guard [Pure]"]
        CIRC_UiV2ProviderModelPickerChip_ui_l0_dom_projection["ui_l0_dom_projection [Pure]"]
        CIRC_UiV2ProviderModelPickerChip_OUT_provider_picker_html(["provider_picker_html"])
        CIRC_UiV2ProviderModelPickerChip_IN_provider_picker_req -->|"provider_picker_req"| CIRC_UiV2ProviderModelPickerChip_ui_l0_view_guard
        CIRC_UiV2ProviderModelPickerChip_ui_l0_view_guard -->|"validated_provider_picker"| CIRC_UiV2ProviderModelPickerChip_ui_l0_dom_projection
        CIRC_UiV2ProviderModelPickerChip_ui_l0_dom_projection -->|"provider_picker_html"| CIRC_UiV2ProviderModelPickerChip_OUT_provider_picker_html
    end
    subgraph CIRC_UiV2SectionFoldChip["UiV2SectionFoldChip (cold: UiV2ChipPolicyTable)"]
        CIRC_UiV2SectionFoldChip_IN_section_fold_req(["section_fold_req"])
        CIRC_UiV2SectionFoldChip_ui_l0_view_guard["ui_l0_view_guard [Pure]"]
        CIRC_UiV2SectionFoldChip_ui_l0_dom_projection["ui_l0_dom_projection [Pure]"]
        CIRC_UiV2SectionFoldChip_OUT_section_fold_html(["section_fold_html"])
        CIRC_UiV2SectionFoldChip_IN_section_fold_req -->|"section_fold_req"| CIRC_UiV2SectionFoldChip_ui_l0_view_guard
        CIRC_UiV2SectionFoldChip_ui_l0_view_guard -->|"validated_section_fold"| CIRC_UiV2SectionFoldChip_ui_l0_dom_projection
        CIRC_UiV2SectionFoldChip_ui_l0_dom_projection -->|"section_fold_html"| CIRC_UiV2SectionFoldChip_OUT_section_fold_html
    end
    subgraph CIRC_UiV2StatusSemanticChip["UiV2StatusSemanticChip (cold: UiV2ChipPolicyTable)"]
        CIRC_UiV2StatusSemanticChip_IN_status_semantic_req(["status_semantic_req"])
        CIRC_UiV2StatusSemanticChip_ui_l0_view_guard["ui_l0_view_guard [Pure]"]
        CIRC_UiV2StatusSemanticChip_ui_l0_dom_projection["ui_l0_dom_projection [Pure]"]
        CIRC_UiV2StatusSemanticChip_OUT_status_semantic_html(["status_semantic_html"])
        CIRC_UiV2StatusSemanticChip_IN_status_semantic_req -->|"status_semantic_req"| CIRC_UiV2StatusSemanticChip_ui_l0_view_guard
        CIRC_UiV2StatusSemanticChip_ui_l0_view_guard -->|"validated_status_semantic"| CIRC_UiV2StatusSemanticChip_ui_l0_dom_projection
        CIRC_UiV2StatusSemanticChip_ui_l0_dom_projection -->|"status_semantic_html"| CIRC_UiV2StatusSemanticChip_OUT_status_semantic_html
    end
    subgraph CIRC_UiV2TaskActionStripChip["UiV2TaskActionStripChip (cold: UiV2ChipPolicyTable)"]
        CIRC_UiV2TaskActionStripChip_IN_task_action_req(["task_action_req"])
        CIRC_UiV2TaskActionStripChip_ui_l0_view_guard["ui_l0_view_guard [Pure]"]
        CIRC_UiV2TaskActionStripChip_ui_l0_dom_projection["ui_l0_dom_projection [Pure]"]
        CIRC_UiV2TaskActionStripChip_OUT_task_action_html(["task_action_html"])
        CIRC_UiV2TaskActionStripChip_IN_task_action_req -->|"task_action_req"| CIRC_UiV2TaskActionStripChip_ui_l0_view_guard
        CIRC_UiV2TaskActionStripChip_ui_l0_view_guard -->|"validated_task_action"| CIRC_UiV2TaskActionStripChip_ui_l0_dom_projection
        CIRC_UiV2TaskActionStripChip_ui_l0_dom_projection -->|"task_action_html"| CIRC_UiV2TaskActionStripChip_OUT_task_action_html
    end
    subgraph CIRC_UiV2ToolTraceFoldChip["UiV2ToolTraceFoldChip (cold: UiV2ChipPolicyTable)"]
        CIRC_UiV2ToolTraceFoldChip_IN_tool_trace_req(["tool_trace_req"])
        CIRC_UiV2ToolTraceFoldChip_ui_l0_view_guard["ui_l0_view_guard [Pure]"]
        CIRC_UiV2ToolTraceFoldChip_ui_l0_dom_projection["ui_l0_dom_projection [Pure]"]
        CIRC_UiV2ToolTraceFoldChip_OUT_tool_trace_html(["tool_trace_html"])
        CIRC_UiV2ToolTraceFoldChip_IN_tool_trace_req -->|"tool_trace_req"| CIRC_UiV2ToolTraceFoldChip_ui_l0_view_guard
        CIRC_UiV2ToolTraceFoldChip_ui_l0_view_guard -->|"validated_tool_trace"| CIRC_UiV2ToolTraceFoldChip_ui_l0_dom_projection
        CIRC_UiV2ToolTraceFoldChip_ui_l0_dom_projection -->|"tool_trace_html"| CIRC_UiV2ToolTraceFoldChip_OUT_tool_trace_html
    end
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
    OBJ_Board[("Board")]
    OBJ_ChainRequest[("ChainRequest")]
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
    OBJ_Workspace -->|"owns"| OBJ_Bug
    OBJ_Workspace -->|"owns"| OBJ_Ticket
    OBJ_Workspace -->|"owns"| OBJ_Task
    OBJ_Workspace -->|"owns"| OBJ_DesignSession
    OBJ_Workspace -->|"owns"| OBJ_PatrolJob
    OBJ_Bug -->|"owns"| OBJ_Ticket
    OBJ_Ticket -->|"owns"| OBJ_Task
    OBJ_Task -->|"owns"| OBJ_Turn
    OBJ_Task -->|"owns"| OBJ_ReviewReceipt
    OBJ_Task -->|"owns"| OBJ_Approval
    OBJ_Task -->|"owns"| OBJ_Board
    OBJ_PatrolJob -->|"owns"| OBJ_PatrolEvent
    OBJ_MemoryEntry -->|"owns"| OBJ_MemoryReconcileLedger
    OBJ_Bug -->|"spawns"| OBJ_Ticket
    OBJ_Task -->|"tracks_archive"| OBJ_Bug
    OBJ_Ticket -->|"carried_by"| OBJ_Task
    OBJ_Task -->|"mints_evidence"| OBJ_ReviewReceipt
    OBJ_Task -->|"projects_to"| OBJ_Board
    FLOW_C_SharedMainSessionClassifierChip["Circuit: SharedMainSessionClassifierChip"]
    FLOW_C_TaskAncestryWalkerChip["Circuit: TaskAncestryWalkerChip"]
    FLOW_C_TaskAncestryWalkerChip --> OBJ_Task
    FLOW_C_ActorProjectAttributionChip["Circuit: ActorProjectAttributionChip"]
    FLOW_C_S5ToolBatchBudgetAndFileChangeChip["Circuit: S5ToolBatchBudgetAndFileChangeChip"]
    WASM_inference_budget_chip[["Sealed WASM: inference-budget-chip"]]
    FLOW_C_S5ToolBatchBudgetAndFileChangeChip --> WASM_inference_budget_chip
    WASM_inference_budget_chip_0_1_0[["Sealed WASM: inference-budget-chip@0.1.0"]]
    FLOW_C_S5ToolBatchBudgetAndFileChangeChip --> WASM_inference_budget_chip_0_1_0
    FLOW_C_S4TimerWakeSettlementChip["Circuit: S4TimerWakeSettlementChip"]
    FLOW_C_S4DependencyDependentsSelectorChip["Circuit: S4DependencyDependentsSelectorChip"]
    FLOW_C_SharedFsmTransitionChip["Circuit: SharedFsmTransitionChip"]
    FLOW_C_SharedTimeWindowChip["Circuit: SharedTimeWindowChip"]
    FLOW_C_SharedActorRoleChip["Circuit: SharedActorRoleChip"]
    FLOW_C_SharedTaskLifecycleChip["Circuit: SharedTaskLifecycleChip"]
    FLOW_C_SharedTaskLifecycleChip --> OBJ_Task
    FLOW_C_SharedProjectScopeChip["Circuit: SharedProjectScopeChip"]
    FLOW_C_SharedReviewReceiptChip["Circuit: SharedReviewReceiptChip"]
    FLOW_C_SharedTaskCardProjectionChip["Circuit: SharedTaskCardProjectionChip"]
    FLOW_C_SharedTaskCardProjectionChip --> OBJ_Task
    FLOW_C_S10ProviderCongestionFeedback["Circuit: S10ProviderCongestionFeedback"]
    FLOW_C_S10ProviderFailover["Circuit: S10ProviderFailover"]
    FLOW_C_S10ProviderSelect["Circuit: S10ProviderSelect"]
    FLOW_C_S11ProjectBoard["Circuit: S11ProjectBoard"]
    FLOW_C_S11ProjectBoard --> OBJ_Board
    FLOW_C_S11ExecutionGraph["Circuit: S11ExecutionGraph"]
    FLOW_C_S11MemberDualStatus["Circuit: S11MemberDualStatus"]
    FLOW_C_S11ProjectOverview["Circuit: S11ProjectOverview"]
    FLOW_C_S11UpstreamDepReadinessPlan["Circuit: S11UpstreamDepReadinessPlan"]
    FLOW_C_S11GraphSemanticAbstractionPlan["Circuit: S11GraphSemanticAbstractionPlan"]
    FLOW_C_S11GraphCriticalPathPlan["Circuit: S11GraphCriticalPathPlan"]
    FLOW_C_S11BoardProjection["Circuit: S11BoardProjection"]
    FLOW_C_S11BoardProjection --> OBJ_Board
    FLOW_C_S11BugViewProjection["Circuit: S11BugViewProjection"]
    FLOW_C_S11BugViewProjection --> OBJ_Bug
    FLOW_C_S11DeadUpstreamAuditProjection["Circuit: S11DeadUpstreamAuditProjection"]
    FLOW_C_S11CallChainStallAndLiveStatsPlan["Circuit: S11CallChainStallAndLiveStatsPlan"]
    FLOW_C_S11ChatJournalFoldAndDedupePlan["Circuit: S11ChatJournalFoldAndDedupePlan"]
    FLOW_C_S11SessionRollbackAndRerunPlan["Circuit: S11SessionRollbackAndRerunPlan"]
    FLOW_C_S11LiveToolStepPlan["Circuit: S11LiveToolStepPlan"]
    FLOW_C_S11SubagentMilestonePlan["Circuit: S11SubagentMilestonePlan"]
    FLOW_C_S1PolicyGovernance["Circuit: S1PolicyGovernance"]
    FLOW_C_S1WorkspaceCreate["Circuit: S1WorkspaceCreate"]
    FLOW_C_S1WorkspaceCreate --> OBJ_Workspace
    FLOW_C_S2BugCreate["Circuit: S2BugCreate"]
    FLOW_C_S2BugCreate --> OBJ_Bug
    FLOW_C_S2BugTransition["Circuit: S2BugTransition"]
    FLOW_C_S2BugTransition --> OBJ_Bug
    FLOW_C_S2BugDispatch["Circuit: S2BugDispatch"]
    FLOW_C_S2BugDispatch --> OBJ_Bug
    FLOW_C_S2BugAutoDispatchPlan["Circuit: S2BugAutoDispatchPlan"]
    FLOW_C_S2BugAutoDispatchPlan --> OBJ_Bug
    FLOW_C_S2AuditTaskPlan["Circuit: S2AuditTaskPlan"]
    FLOW_C_S2AuditTaskPlan --> OBJ_Bug
    FLOW_C_S2AuditTaskPlan --> OBJ_Task
    FLOW_C_S3RemoteTicketRecoveryPlan["Circuit: S3RemoteTicketRecoveryPlan"]
    FLOW_C_S3RemoteTicketRecoveryPlan --> OBJ_Ticket
    FLOW_C_S3IncomingTicketReportSettlementPlan["Circuit: S3IncomingTicketReportSettlementPlan"]
    FLOW_C_S3IncomingTicketReportSettlementPlan --> OBJ_Ticket
    FLOW_C_S9ProviderErrorIntakePlan["Circuit: S9ProviderErrorIntakePlan"]
    FLOW_C_S9ProviderErrorIntakePlan --> OBJ_Ticket
    FLOW_C_S3TicketCreateAdmission["Circuit: S3TicketCreateAdmission"]
    FLOW_C_S3TicketCreateAdmission --> OBJ_Ticket
    FLOW_C_S3TicketDispatch["Circuit: S3TicketDispatch"]
    FLOW_C_S3TicketDispatch --> OBJ_Ticket
    FLOW_C_S3TicketSettlement["Circuit: S3TicketSettlement"]
    FLOW_C_S3TicketSettlement --> OBJ_Ticket
    FLOW_C_S3InFlightTicketIdsPlan["Circuit: S3InFlightTicketIdsPlan"]
    FLOW_C_S3InFlightTicketIdsPlan --> OBJ_Ticket
    FLOW_C_S4TaskCloseTurn["Circuit: S4TaskCloseTurn"]
    FLOW_C_S4TaskCloseTurn --> OBJ_Task
    FLOW_C_S4TaskCloseTurn --> OBJ_Turn
    FLOW_C_S4TaskCreateAdmission["Circuit: S4TaskCreateAdmission"]
    FLOW_C_S4TaskCreateAdmission --> OBJ_Task
    FLOW_C_S4DeadUpstreamAuditDispatch["Circuit: S4DeadUpstreamAuditDispatch"]
    FLOW_C_S4DeadUpstreamCleanupHandoff["Circuit: S4DeadUpstreamCleanupHandoff"]
    FLOW_C_S4TaskMutation["Circuit: S4TaskMutation"]
    FLOW_C_S4TaskMutation --> OBJ_Task
    FLOW_C_S4TaskCloseSettlementPlan["Circuit: S4TaskCloseSettlementPlan"]
    FLOW_C_S4TaskCloseSettlementPlan --> OBJ_Task
    FLOW_C_S2StorageRetentionSweepPlan["Circuit: S2StorageRetentionSweepPlan"]
    FLOW_C_S4SwarmTaskSpawn["Circuit: S4SwarmTaskSpawn"]
    FLOW_C_S4SwarmTaskSpawn --> OBJ_Task
    FLOW_C_S4TaskWakeup["Circuit: S4TaskWakeup"]
    FLOW_C_S4TaskWakeup --> OBJ_Task
    FLOW_C_S5ToolSandboxPlan["Circuit: S5ToolSandboxPlan"]
    FLOW_C_S5AgyContextPreparationPlan["Circuit: S5AgyContextPreparationPlan"]
    FLOW_C_S5AgyContextPreparationPlan --> OBJ_Turn
    FLOW_C_S5LocalBrowserStrategyPlan["Circuit: S5LocalBrowserStrategyPlan"]
    FLOW_C_S5LocalBrowserStrategyPlan --> OBJ_Turn
    FLOW_C_S5StaticSystemPromptPlan["Circuit: S5StaticSystemPromptPlan"]
    FLOW_C_S5StaticSystemPromptPlan --> OBJ_Turn
    FLOW_C_S5TurnContextPrefixAndResumePlan["Circuit: S5TurnContextPrefixAndResumePlan"]
    FLOW_C_S5TurnContextPrefixAndResumePlan --> OBJ_Turn
    FLOW_C_S5CheckpointRotationCommitPlan["Circuit: S5CheckpointRotationCommitPlan"]
    FLOW_C_S5CheckpointRotationCommitPlan --> OBJ_Turn
    FLOW_C_S5StepContextBudgetPlan["Circuit: S5StepContextBudgetPlan"]
    FLOW_C_S5StepContextBudgetPlan --> OBJ_Turn
    WASM_inference_budget_chip[["Sealed WASM: inference-budget-chip"]]
    FLOW_C_S5StepContextBudgetPlan --> WASM_inference_budget_chip
    WASM_inference_budget_chip_0_1_0[["Sealed WASM: inference-budget-chip@0.1.0"]]
    FLOW_C_S5StepContextBudgetPlan --> WASM_inference_budget_chip_0_1_0
    FLOW_C_S5TurnContextTailProjectionPlan["Circuit: S5TurnContextTailProjectionPlan"]
    FLOW_C_S5TurnContextTailProjectionPlan --> OBJ_Turn
    FLOW_C_S5OwnershipReturnSettlement["Circuit: S5OwnershipReturnSettlement"]
    FLOW_C_S5OwnershipReturnSettlement --> OBJ_Turn
    FLOW_C_S5HybridPeerHandoffSettlement["Circuit: S5HybridPeerHandoffSettlement"]
    FLOW_C_S5HybridPeerHandoffSettlement --> OBJ_Turn
    FLOW_C_S5PiRpcTurnSettlement["Circuit: S5PiRpcTurnSettlement"]
    FLOW_C_S5PiRpcTurnSettlement --> OBJ_Turn
    FLOW_C_S5DelegatedTurnFinishPlan["Circuit: S5DelegatedTurnFinishPlan"]
    FLOW_C_S5DelegatedTurnFinishPlan --> OBJ_Turn
    FLOW_C_S5TurnEndJournalMutationPlan["Circuit: S5TurnEndJournalMutationPlan"]
    FLOW_C_S5TurnEndJournalMutationPlan --> OBJ_Turn
    FLOW_C_S5DelegatedOutcomeNoticePlan["Circuit: S5DelegatedOutcomeNoticePlan"]
    FLOW_C_S5DelegatedOutcomeNoticePlan --> OBJ_Turn
    FLOW_C_S5TurnEndPostCommitPlan["Circuit: S5TurnEndPostCommitPlan"]
    FLOW_C_S5TurnEndPostCommitPlan --> OBJ_Turn
    FLOW_C_S5StreamAttemptAdjudicator["Circuit: S5StreamAttemptAdjudicator"]
    FLOW_C_S5StreamAttemptAdjudicator --> OBJ_Turn
    FLOW_C_S5StreamStepOutputAdjudicator["Circuit: S5StreamStepOutputAdjudicator"]
    FLOW_C_S5StreamStepOutputAdjudicator --> OBJ_Turn
    FLOW_C_S5StreamStepErrorAdjudicator["Circuit: S5StreamStepErrorAdjudicator"]
    FLOW_C_S5StreamStepErrorAdjudicator --> OBJ_Turn
    FLOW_C_S5CheckpointRotationResponse["Circuit: S5CheckpointRotationResponse"]
    FLOW_C_S5CheckpointRotationResponse --> OBJ_Turn
    FLOW_C_S5ReviewAcceptance["Circuit: S5ReviewAcceptance"]
    FLOW_C_S5ReviewAcceptance --> OBJ_Turn
    FLOW_C_S5ReviewTierPlan["Circuit: S5ReviewTierPlan"]
    FLOW_C_S5ReviewTierPlan --> OBJ_Turn
    FLOW_C_S5ExplicitSessionConclusionPlan["Circuit: S5ExplicitSessionConclusionPlan"]
    FLOW_C_S5ExplicitSessionConclusionPlan --> OBJ_Turn
    FLOW_C_S5TicketDeliveryAcceptancePlan["Circuit: S5TicketDeliveryAcceptancePlan"]
    FLOW_C_S5TicketDeliveryAcceptancePlan --> OBJ_Ticket
    FLOW_C_S5TicketDeliveryAcceptancePlan --> OBJ_Turn
    FLOW_C_S5CascadeCloseChildrenPlan["Circuit: S5CascadeCloseChildrenPlan"]
    FLOW_C_S5CascadeCloseChildrenPlan --> OBJ_Turn
    FLOW_C_S5StreamStepRoute["Circuit: S5StreamStepRoute"]
    FLOW_C_S5StreamStepRoute --> OBJ_Turn
    FLOW_C_S5TaskPathReviewTierPlan["Circuit: S5TaskPathReviewTierPlan"]
    FLOW_C_S5TaskPathReviewTierPlan --> OBJ_Task
    FLOW_C_S5TaskPathReviewTierPlan --> OBJ_Turn
    FLOW_C_S5ToolExecGate["Circuit: S5ToolExecGate"]
    FLOW_C_S5ToolExecGate --> OBJ_Turn
    FLOW_C_S6ApprovalResolutionPlan["Circuit: S6ApprovalResolutionPlan"]
    FLOW_C_S6ApprovalResolutionPlan --> OBJ_Approval
    FLOW_C_S6ChatIntakeRoute["Circuit: S6ChatIntakeRoute"]
    FLOW_C_S6EscalationTriage["Circuit: S6EscalationTriage"]
    FLOW_C_S6InboxIntake["Circuit: S6InboxIntake"]
    FLOW_C_S6IntakeSettlement["Circuit: S6IntakeSettlement"]
    FLOW_C_S7BootRecoveryPlan["Circuit: S7BootRecoveryPlan"]
    FLOW_C_S7PatrolIngest["Circuit: S7PatrolIngest"]
    FLOW_C_S7ActiveStallSweepPlan["Circuit: S7ActiveStallSweepPlan"]
    FLOW_C_S7UsageTelemetryAggregation["Circuit: S7UsageTelemetryAggregation"]
    FLOW_C_S8MemorySettlement["Circuit: S8MemorySettlement"]
    FLOW_C_S8DesignAdmission["Circuit: S8DesignAdmission"]
    FLOW_C_S8DesignDeliverablePlan["Circuit: S8DesignDeliverablePlan"]
    FLOW_C_S8DesignRoundSettlement["Circuit: S8DesignRoundSettlement"]
    FLOW_C_S8MemoryCurationActivationPlan["Circuit: S8MemoryCurationActivationPlan"]
    FLOW_C_S8MemoryCurationActivationPlan --> OBJ_Approval
    FLOW_C_S8PendingMemoryProjectionAndReviewPlan["Circuit: S8PendingMemoryProjectionAndReviewPlan"]
    FLOW_C_S8PendingMemoryProjectionAndReviewPlan --> OBJ_Approval
    FLOW_C_S9QqbotInbound["Circuit: S9QqbotInbound"]
    FLOW_C_S9ClusterRoute["Circuit: S9ClusterRoute"]
    FLOW_C_S9BrowserOpPlan["Circuit: S9BrowserOpPlan"]
    FLOW_C_S9BrowserTakeoverPlan["Circuit: S9BrowserTakeoverPlan"]
    FLOW_C_UiV2AppShellCircuit["Circuit: UiV2AppShellCircuit"]
    FLOW_C_UiV2BorderlessStreamCircuit["Circuit: UiV2BorderlessStreamCircuit"]
    FLOW_C_UiV2CeoPulseCkptCircuit["Circuit: UiV2CeoPulseCkptCircuit"]
    FLOW_C_UiV2ComposerInjectCircuit["Circuit: UiV2ComposerInjectCircuit"]
    FLOW_C_UiV2DualLayerSettingsCircuit["Circuit: UiV2DualLayerSettingsCircuit"]
    FLOW_C_UiV2ProjectGlobalPanelsCircuit["Circuit: UiV2ProjectGlobalPanelsCircuit"]
    FLOW_C_UiV2SpaceIndexCircuit["Circuit: UiV2SpaceIndexCircuit"]
    FLOW_C_UiV2ActionBarCardChip["Circuit: UiV2ActionBarCardChip"]
    FLOW_C_UiV2BatchTriageListChip["Circuit: UiV2BatchTriageListChip"]
    FLOW_C_UiV2BentoGridPickerChip["Circuit: UiV2BentoGridPickerChip"]
    FLOW_C_UiV2EndpointAccountChip["Circuit: UiV2EndpointAccountChip"]
    FLOW_C_UiV2McpPickerChip["Circuit: UiV2McpPickerChip"]
    FLOW_C_UiV2PillTabStripChip["Circuit: UiV2PillTabStripChip"]
    FLOW_C_UiV2PlanarGroupListChip["Circuit: UiV2PlanarGroupListChip"]
    FLOW_C_UiV2PresentDeliverableChip["Circuit: UiV2PresentDeliverableChip"]
    FLOW_C_UiV2ProviderModelPickerChip["Circuit: UiV2ProviderModelPickerChip"]
    FLOW_C_UiV2SectionFoldChip["Circuit: UiV2SectionFoldChip"]
    FLOW_C_UiV2StatusSemanticChip["Circuit: UiV2StatusSemanticChip"]
    FLOW_C_UiV2TaskActionStripChip["Circuit: UiV2TaskActionStripChip"]
    FLOW_C_UiV2TaskActionStripChip --> OBJ_Task
    FLOW_C_UiV2ToolTraceFoldChip["Circuit: UiV2ToolTraceFoldChip"]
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
    PERM_any_kernel_tool__cluster__{"any:kernel_tool->cluster.*"}
    TGT_cluster__[("cluster.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__cluster__
    PERM_any_kernel_tool__cluster__ -->|"allow"| TGT_cluster__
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
    PERM_any_kernel_tool__desktop__{"any:kernel_tool->desktop.*"}
    TGT_desktop__[("desktop.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__desktop__
    PERM_any_kernel_tool__desktop__ -->|"allow"| TGT_desktop__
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
    PERM_any_kernel_tool__evo__{"any:kernel_tool->evo.*"}
    TGT_evo__[("evo.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__evo__
    PERM_any_kernel_tool__evo__ -->|"allow"| TGT_evo__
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
    PERM_any_kernel_tool__gov__{"any:kernel_tool->gov.*"}
    TGT_gov__[("gov.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__gov__
    PERM_any_kernel_tool__gov__ -->|"allow"| TGT_gov__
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
    PERM_any_kernel_tool__media__{"any:kernel_tool->media.*"}
    TGT_media__[("media.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__media__
    PERM_any_kernel_tool__media__ -->|"allow"| TGT_media__
    ACT_any(["any"])
    PERM_any_kernel_tool__memory__{"any:kernel_tool->memory.*"}
    TGT_memory__[("memory.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__memory__
    PERM_any_kernel_tool__memory__ -->|"allow"| TGT_memory__
    ACT_any(["any"])
    PERM_any_kernel_tool__mobile__{"any:kernel_tool->mobile.*"}
    TGT_mobile__[("mobile.*")]
    ACT_any -->|"kernel_tool"| PERM_any_kernel_tool__mobile__
    PERM_any_kernel_tool__mobile__ -->|"allow"| TGT_mobile__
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
    PERM_http_client_http_gateway___api_checkpoints_backfill_three_t{"http_client:http_gateway->/api/checkpoints/backfill-three-tier"}
    TGT__api_checkpoints_backfill_three_tier[("/api/checkpoints/backfill-three-tier")]
    ACT_http_client -->|"http_gateway"| PERM_http_client_http_gateway___api_checkpoints_backfill_three_t
    PERM_http_client_http_gateway___api_checkpoints_backfill_three_t -->|"allow"| TGT__api_checkpoints_backfill_three_tier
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
    ACT_Ceo(["Ceo"])
    PERM_Ceo____deny{"Ceo:*->deny"}
    TGT_Target[("Target")]
    ACT_Ceo -->|"*"| PERM_Ceo____deny
    PERM_Ceo____deny -->|"deny"| TGT_Target
    ACT_Explicit(["Explicit"])
    PERM_Explicit____deny{"Explicit:*->deny"}
    TGT_Target[("Target")]
    ACT_Explicit -->|"*"| PERM_Explicit____deny
    PERM_Explicit____deny -->|"deny"| TGT_Target
    ACT_Implicit(["Implicit"])
    PERM_Implicit____deny{"Implicit:*->deny"}
    TGT_Target[("Target")]
    ACT_Implicit -->|"*"| PERM_Implicit____deny
    PERM_Implicit____deny -->|"deny"| TGT_Target
    ACT_Memory(["Memory"])
    PERM_Memory____deny{"Memory:*->deny"}
    TGT_Target[("Target")]
    ACT_Memory -->|"*"| PERM_Memory____deny
    PERM_Memory____deny -->|"deny"| TGT_Target
    ACT_Patrol(["Patrol"])
    PERM_Patrol____deny{"Patrol:*->deny"}
    TGT_Target[("Target")]
    ACT_Patrol -->|"*"| PERM_Patrol____deny
    PERM_Patrol____deny -->|"deny"| TGT_Target
    ACT_Auditor(["Auditor"])
    PERM_Auditor____deny{"Auditor:*->deny"}
    TGT_Target[("Target")]
    ACT_Auditor -->|"*"| PERM_Auditor____deny
    PERM_Auditor____deny -->|"deny"| TGT_Target
    ACT_TechMaster(["TechMaster"])
    PERM_TechMaster____deny{"TechMaster:*->deny"}
    TGT_Target[("Target")]
    ACT_TechMaster -->|"*"| PERM_TechMaster____deny
    PERM_TechMaster____deny -->|"deny"| TGT_Target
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
    PCIRC_TaskAncestryWalkerChip["TaskAncestryWalkerChip (Pure)"]
    PERM_any_kernel_tool__task__ -->|allows| PCIRC_TaskAncestryWalkerChip
    PERM_external_acp_acp_jsonrpc__ha_tasks_list -->|allows| PCIRC_TaskAncestryWalkerChip
    PERM_http_client_http_gateway___api_tasks -->|allows| PCIRC_TaskAncestryWalkerChip
    PERM_http_client_http_gateway___api_tasks__id_ -->|allows| PCIRC_TaskAncestryWalkerChip
    PERM_http_client_http_gateway___api_tasks__id__journal -->|allows| PCIRC_TaskAncestryWalkerChip
    PERM_http_client_http_gateway___api_tasks__id__kernel_tool -->|allows| PCIRC_TaskAncestryWalkerChip
    PERM_http_client_http_gateway___api_tasks__id__steer -->|allows| PCIRC_TaskAncestryWalkerChip
    PERM_human_http_api__task__ -->|allows| PCIRC_TaskAncestryWalkerChip
    PERM_human_http_query__task__ -->|allows| PCIRC_TaskAncestryWalkerChip
    PCIRC_S5ToolBatchBudgetAndFileChangeChip["S5ToolBatchBudgetAndFileChangeChip (Pure)"]
    PERM____deny -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__android__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__approval__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__ask__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__board__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__browser__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__bug__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__charter__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__checkpoint__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__cluster__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__code__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__comm__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__cua__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__desktop__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__edge__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__escalate__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__evo__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__exec__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__file__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__fs__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__gov__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__image__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__inbox__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__ledger__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__mcp__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__media__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__memory__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__mobile__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__node__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__patrol__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__permission__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__plan__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__plugin__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__policy__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__qqbot__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__remote__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__review__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__schedule__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__scope__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__session__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__swarm__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__task__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__tech_master__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__ticket__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__timer__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__tool__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__upgrade__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__user__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__vault__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__vdag__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__vscreen__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PERM_any_kernel_tool__workspace__ -->|allows| PCIRC_S5ToolBatchBudgetAndFileChangeChip
    PCIRC_SharedFsmTransitionChip["SharedFsmTransitionChip (Pure)"]
    PERM____deny -->|allows| PCIRC_SharedFsmTransitionChip
    PERM_Auditor____deny -->|allows| PCIRC_SharedFsmTransitionChip
    PERM_Ceo____deny -->|allows| PCIRC_SharedFsmTransitionChip
    PERM_Explicit____deny -->|allows| PCIRC_SharedFsmTransitionChip
    PERM_Implicit____deny -->|allows| PCIRC_SharedFsmTransitionChip
    PERM_Memory____deny -->|allows| PCIRC_SharedFsmTransitionChip
    PERM_Patrol____deny -->|allows| PCIRC_SharedFsmTransitionChip
    PERM_TechMaster____deny -->|allows| PCIRC_SharedFsmTransitionChip
    PCIRC_SharedTaskLifecycleChip["SharedTaskLifecycleChip (Pure)"]
    PERM_any_kernel_tool__task__ -->|allows| PCIRC_SharedTaskLifecycleChip
    PERM_external_acp_acp_jsonrpc__ha_tasks_list -->|allows| PCIRC_SharedTaskLifecycleChip
    PERM_http_client_http_gateway___api_tasks -->|allows| PCIRC_SharedTaskLifecycleChip
    PERM_http_client_http_gateway___api_tasks__id_ -->|allows| PCIRC_SharedTaskLifecycleChip
    PERM_http_client_http_gateway___api_tasks__id__journal -->|allows| PCIRC_SharedTaskLifecycleChip
    PERM_http_client_http_gateway___api_tasks__id__kernel_tool -->|allows| PCIRC_SharedTaskLifecycleChip
    PERM_http_client_http_gateway___api_tasks__id__steer -->|allows| PCIRC_SharedTaskLifecycleChip
    PERM_human_http_api__task__ -->|allows| PCIRC_SharedTaskLifecycleChip
    PERM_human_http_query__task__ -->|allows| PCIRC_SharedTaskLifecycleChip
    PCIRC_SharedTaskCardProjectionChip["SharedTaskCardProjectionChip (Pure)"]
    PERM_any_kernel_tool__task__ -->|allows| PCIRC_SharedTaskCardProjectionChip
    PERM_external_acp_acp_jsonrpc__ha_tasks_list -->|allows| PCIRC_SharedTaskCardProjectionChip
    PERM_http_client_http_gateway___api_tasks -->|allows| PCIRC_SharedTaskCardProjectionChip
    PERM_http_client_http_gateway___api_tasks__id_ -->|allows| PCIRC_SharedTaskCardProjectionChip
    PERM_http_client_http_gateway___api_tasks__id__journal -->|allows| PCIRC_SharedTaskCardProjectionChip
    PERM_http_client_http_gateway___api_tasks__id__kernel_tool -->|allows| PCIRC_SharedTaskCardProjectionChip
    PERM_http_client_http_gateway___api_tasks__id__steer -->|allows| PCIRC_SharedTaskCardProjectionChip
    PERM_human_http_api__task__ -->|allows| PCIRC_SharedTaskCardProjectionChip
    PERM_human_http_query__task__ -->|allows| PCIRC_SharedTaskCardProjectionChip
    PCIRC_S11ProjectBoard["S11ProjectBoard (Pure)"]
    PERM_any_kernel_tool__board__ -->|allows| PCIRC_S11ProjectBoard
    PERM_http_client_http_gateway___api_projects__project_id__swarm_ -->|allows| PCIRC_S11ProjectBoard
    PCIRC_S11ExecutionGraph["S11ExecutionGraph (Pure)"]
    PERM____deny -->|allows| PCIRC_S11ExecutionGraph
    PCIRC_S11BoardProjection["S11BoardProjection (Pure)"]
    PERM_any_kernel_tool__board__ -->|allows| PCIRC_S11BoardProjection
    PERM_http_client_http_gateway___api_projects__project_id__swarm_ -->|allows| PCIRC_S11BoardProjection
    PCIRC_S11BugViewProjection["S11BugViewProjection (Pure)"]
    PERM_any_kernel_tool__bug__ -->|allows| PCIRC_S11BugViewProjection
    PERM_http_client_http_gateway___api_agents__key__debug_context -->|allows| PCIRC_S11BugViewProjection
    PERM_http_client_http_gateway___api_bugs -->|allows| PCIRC_S11BugViewProjection
    PERM_human_http_api__bug__ -->|allows| PCIRC_S11BugViewProjection
    PCIRC_S11LiveToolStepPlan["S11LiveToolStepPlan (Pure)"]
    PERM____deny -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__android__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__approval__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__ask__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__board__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__browser__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__bug__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__charter__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__checkpoint__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__cluster__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__code__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__comm__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__cua__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__desktop__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__edge__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__escalate__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__evo__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__exec__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__file__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__fs__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__gov__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__image__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__inbox__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__ledger__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__mcp__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__media__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__memory__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__mobile__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__node__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__patrol__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__permission__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__plan__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__plugin__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__policy__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__qqbot__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__remote__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__review__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__schedule__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__scope__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__session__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__swarm__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__task__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__tech_master__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__ticket__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__timer__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__tool__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__upgrade__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__user__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__vault__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__vdag__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__vscreen__ -->|allows| PCIRC_S11LiveToolStepPlan
    PERM_any_kernel_tool__workspace__ -->|allows| PCIRC_S11LiveToolStepPlan
    PCIRC_S1PolicyGovernance["S1PolicyGovernance (Pure)"]
    PERM____deny -->|allows| PCIRC_S1PolicyGovernance
    PERM_Auditor____deny -->|allows| PCIRC_S1PolicyGovernance
    PERM_Ceo____deny -->|allows| PCIRC_S1PolicyGovernance
    PERM_Explicit____deny -->|allows| PCIRC_S1PolicyGovernance
    PERM_Implicit____deny -->|allows| PCIRC_S1PolicyGovernance
    PERM_Memory____deny -->|allows| PCIRC_S1PolicyGovernance
    PERM_Patrol____deny -->|allows| PCIRC_S1PolicyGovernance
    PERM_TechMaster____deny -->|allows| PCIRC_S1PolicyGovernance
    PCIRC_S1WorkspaceCreate["S1WorkspaceCreate (Pure)"]
    PERM_any_kernel_tool__workspace__ -->|allows| PCIRC_S1WorkspaceCreate
    PERM_cluster_peer_zterm_envelope__workspace_sync -->|allows| PCIRC_S1WorkspaceCreate
    PERM_http_client_http_gateway___api_workspaces -->|allows| PCIRC_S1WorkspaceCreate
    PERM_human_http_api__workspace__ -->|allows| PCIRC_S1WorkspaceCreate
    PCIRC_S2BugCreate["S2BugCreate (Pure)"]
    PERM_any_kernel_tool__bug__ -->|allows| PCIRC_S2BugCreate
    PERM_http_client_http_gateway___api_agents__key__debug_context -->|allows| PCIRC_S2BugCreate
    PERM_http_client_http_gateway___api_bugs -->|allows| PCIRC_S2BugCreate
    PERM_human_http_api__bug__ -->|allows| PCIRC_S2BugCreate
    PCIRC_S2BugTransition["S2BugTransition (Pure)"]
    PERM_any_kernel_tool__bug__ -->|allows| PCIRC_S2BugTransition
    PERM_http_client_http_gateway___api_agents__key__debug_context -->|allows| PCIRC_S2BugTransition
    PERM_http_client_http_gateway___api_bugs -->|allows| PCIRC_S2BugTransition
    PERM_human_http_api__bug__ -->|allows| PCIRC_S2BugTransition
    PCIRC_S2BugDispatch["S2BugDispatch (Pure)"]
    PERM_any_kernel_tool__bug__ -->|allows| PCIRC_S2BugDispatch
    PERM_http_client_http_gateway___api_agents__key__debug_context -->|allows| PCIRC_S2BugDispatch
    PERM_http_client_http_gateway___api_bugs -->|allows| PCIRC_S2BugDispatch
    PERM_human_http_api__bug__ -->|allows| PCIRC_S2BugDispatch
    PCIRC_S2BugAutoDispatchPlan["S2BugAutoDispatchPlan (Pure)"]
    PERM_any_kernel_tool__bug__ -->|allows| PCIRC_S2BugAutoDispatchPlan
    PERM_http_client_http_gateway___api_agents__key__debug_context -->|allows| PCIRC_S2BugAutoDispatchPlan
    PERM_http_client_http_gateway___api_bugs -->|allows| PCIRC_S2BugAutoDispatchPlan
    PERM_human_http_api__bug__ -->|allows| PCIRC_S2BugAutoDispatchPlan
    PCIRC_S2AuditTaskPlan["S2AuditTaskPlan (Pure)"]
    PERM_any_kernel_tool__bug__ -->|allows| PCIRC_S2AuditTaskPlan
    PERM_any_kernel_tool__task__ -->|allows| PCIRC_S2AuditTaskPlan
    PERM_external_acp_acp_jsonrpc__ha_tasks_list -->|allows| PCIRC_S2AuditTaskPlan
    PERM_http_client_http_gateway___api_agents__key__debug_context -->|allows| PCIRC_S2AuditTaskPlan
    PERM_http_client_http_gateway___api_bugs -->|allows| PCIRC_S2AuditTaskPlan
    PERM_http_client_http_gateway___api_tasks -->|allows| PCIRC_S2AuditTaskPlan
    PERM_http_client_http_gateway___api_tasks__id_ -->|allows| PCIRC_S2AuditTaskPlan
    PERM_http_client_http_gateway___api_tasks__id__journal -->|allows| PCIRC_S2AuditTaskPlan
    PERM_http_client_http_gateway___api_tasks__id__kernel_tool -->|allows| PCIRC_S2AuditTaskPlan
    PERM_http_client_http_gateway___api_tasks__id__steer -->|allows| PCIRC_S2AuditTaskPlan
    PERM_human_http_api__bug__ -->|allows| PCIRC_S2AuditTaskPlan
    PERM_human_http_api__task__ -->|allows| PCIRC_S2AuditTaskPlan
    PERM_human_http_query__task__ -->|allows| PCIRC_S2AuditTaskPlan
    PCIRC_S3RemoteTicketRecoveryPlan["S3RemoteTicketRecoveryPlan (Pure)"]
    PERM_any_kernel_tool__ticket__ -->|allows| PCIRC_S3RemoteTicketRecoveryPlan
    PERM_cluster_peer_zterm_envelope__CLUSTER_PROTOCOL_VERSION -->|allows| PCIRC_S3RemoteTicketRecoveryPlan
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_DISPATCH_PROTOC -->|allows| PCIRC_S3RemoteTicketRecoveryPlan
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_REPORT_PROTOCOL -->|allows| PCIRC_S3RemoteTicketRecoveryPlan
    PERM_cluster_peer_zterm_envelope__ZTERM_HTTP_REQ_TOPIC -->|allows| PCIRC_S3RemoteTicketRecoveryPlan
    PERM_cluster_peer_zterm_envelope__ZTERM_HTTP_RESP_TOPIC -->|allows| PCIRC_S3RemoteTicketRecoveryPlan
    PERM_cluster_peer_zterm_envelope__ZTERM_SSE_EVENT_TOPIC -->|allows| PCIRC_S3RemoteTicketRecoveryPlan
    PERM_cluster_peer_zterm_envelope__ZTERM_SSE_SUB_TOPIC -->|allows| PCIRC_S3RemoteTicketRecoveryPlan
    PERM_cluster_peer_zterm_envelope__ZTERM_UDP_ANSWER_TOPIC -->|allows| PCIRC_S3RemoteTicketRecoveryPlan
    PERM_cluster_peer_zterm_envelope__ZTERM_UDP_OFFER_TOPIC -->|allows| PCIRC_S3RemoteTicketRecoveryPlan
    PERM_cluster_peer_zterm_envelope__comm_send -->|allows| PCIRC_S3RemoteTicketRecoveryPlan
    PERM_cluster_peer_zterm_envelope__provider_error -->|allows| PCIRC_S3RemoteTicketRecoveryPlan
    PERM_cluster_peer_zterm_envelope__qqbot_inbound -->|allows| PCIRC_S3RemoteTicketRecoveryPlan
    PERM_cluster_peer_zterm_envelope__qqbot_send -->|allows| PCIRC_S3RemoteTicketRecoveryPlan
    PERM_cluster_peer_zterm_envelope__remote_ask_ceo -->|allows| PCIRC_S3RemoteTicketRecoveryPlan
    PERM_cluster_peer_zterm_envelope__ticket_create -->|allows| PCIRC_S3RemoteTicketRecoveryPlan
    PERM_cluster_peer_zterm_envelope__ticket_rejected -->|allows| PCIRC_S3RemoteTicketRecoveryPlan
    PERM_cluster_peer_zterm_envelope__ticket_resolved -->|allows| PCIRC_S3RemoteTicketRecoveryPlan
    PERM_cluster_peer_zterm_envelope__workspace_sync -->|allows| PCIRC_S3RemoteTicketRecoveryPlan
    PERM_human_http_api__ticket__ -->|allows| PCIRC_S3RemoteTicketRecoveryPlan
    PCIRC_S3IncomingTicketReportSettlementPlan["S3IncomingTicketReportSettlementPlan (Pure)"]
    PERM_any_kernel_tool__ticket__ -->|allows| PCIRC_S3IncomingTicketReportSettlementPlan
    PERM_cluster_peer_zterm_envelope__CLUSTER_PROTOCOL_VERSION -->|allows| PCIRC_S3IncomingTicketReportSettlementPlan
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_DISPATCH_PROTOC -->|allows| PCIRC_S3IncomingTicketReportSettlementPlan
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_REPORT_PROTOCOL -->|allows| PCIRC_S3IncomingTicketReportSettlementPlan
    PERM_cluster_peer_zterm_envelope__ZTERM_HTTP_REQ_TOPIC -->|allows| PCIRC_S3IncomingTicketReportSettlementPlan
    PERM_cluster_peer_zterm_envelope__ZTERM_HTTP_RESP_TOPIC -->|allows| PCIRC_S3IncomingTicketReportSettlementPlan
    PERM_cluster_peer_zterm_envelope__ZTERM_SSE_EVENT_TOPIC -->|allows| PCIRC_S3IncomingTicketReportSettlementPlan
    PERM_cluster_peer_zterm_envelope__ZTERM_SSE_SUB_TOPIC -->|allows| PCIRC_S3IncomingTicketReportSettlementPlan
    PERM_cluster_peer_zterm_envelope__ZTERM_UDP_ANSWER_TOPIC -->|allows| PCIRC_S3IncomingTicketReportSettlementPlan
    PERM_cluster_peer_zterm_envelope__ZTERM_UDP_OFFER_TOPIC -->|allows| PCIRC_S3IncomingTicketReportSettlementPlan
    PERM_cluster_peer_zterm_envelope__comm_send -->|allows| PCIRC_S3IncomingTicketReportSettlementPlan
    PERM_cluster_peer_zterm_envelope__provider_error -->|allows| PCIRC_S3IncomingTicketReportSettlementPlan
    PERM_cluster_peer_zterm_envelope__qqbot_inbound -->|allows| PCIRC_S3IncomingTicketReportSettlementPlan
    PERM_cluster_peer_zterm_envelope__qqbot_send -->|allows| PCIRC_S3IncomingTicketReportSettlementPlan
    PERM_cluster_peer_zterm_envelope__remote_ask_ceo -->|allows| PCIRC_S3IncomingTicketReportSettlementPlan
    PERM_cluster_peer_zterm_envelope__ticket_create -->|allows| PCIRC_S3IncomingTicketReportSettlementPlan
    PERM_cluster_peer_zterm_envelope__ticket_rejected -->|allows| PCIRC_S3IncomingTicketReportSettlementPlan
    PERM_cluster_peer_zterm_envelope__ticket_resolved -->|allows| PCIRC_S3IncomingTicketReportSettlementPlan
    PERM_cluster_peer_zterm_envelope__workspace_sync -->|allows| PCIRC_S3IncomingTicketReportSettlementPlan
    PERM_human_http_api__ticket__ -->|allows| PCIRC_S3IncomingTicketReportSettlementPlan
    PCIRC_S9ProviderErrorIntakePlan["S9ProviderErrorIntakePlan (Pure)"]
    PERM_any_kernel_tool__ticket__ -->|allows| PCIRC_S9ProviderErrorIntakePlan
    PERM_cluster_peer_zterm_envelope__CLUSTER_PROTOCOL_VERSION -->|allows| PCIRC_S9ProviderErrorIntakePlan
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_DISPATCH_PROTOC -->|allows| PCIRC_S9ProviderErrorIntakePlan
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_REPORT_PROTOCOL -->|allows| PCIRC_S9ProviderErrorIntakePlan
    PERM_cluster_peer_zterm_envelope__ZTERM_HTTP_REQ_TOPIC -->|allows| PCIRC_S9ProviderErrorIntakePlan
    PERM_cluster_peer_zterm_envelope__ZTERM_HTTP_RESP_TOPIC -->|allows| PCIRC_S9ProviderErrorIntakePlan
    PERM_cluster_peer_zterm_envelope__ZTERM_SSE_EVENT_TOPIC -->|allows| PCIRC_S9ProviderErrorIntakePlan
    PERM_cluster_peer_zterm_envelope__ZTERM_SSE_SUB_TOPIC -->|allows| PCIRC_S9ProviderErrorIntakePlan
    PERM_cluster_peer_zterm_envelope__ZTERM_UDP_ANSWER_TOPIC -->|allows| PCIRC_S9ProviderErrorIntakePlan
    PERM_cluster_peer_zterm_envelope__ZTERM_UDP_OFFER_TOPIC -->|allows| PCIRC_S9ProviderErrorIntakePlan
    PERM_cluster_peer_zterm_envelope__comm_send -->|allows| PCIRC_S9ProviderErrorIntakePlan
    PERM_cluster_peer_zterm_envelope__provider_error -->|allows| PCIRC_S9ProviderErrorIntakePlan
    PERM_cluster_peer_zterm_envelope__qqbot_inbound -->|allows| PCIRC_S9ProviderErrorIntakePlan
    PERM_cluster_peer_zterm_envelope__qqbot_send -->|allows| PCIRC_S9ProviderErrorIntakePlan
    PERM_cluster_peer_zterm_envelope__remote_ask_ceo -->|allows| PCIRC_S9ProviderErrorIntakePlan
    PERM_cluster_peer_zterm_envelope__ticket_create -->|allows| PCIRC_S9ProviderErrorIntakePlan
    PERM_cluster_peer_zterm_envelope__ticket_rejected -->|allows| PCIRC_S9ProviderErrorIntakePlan
    PERM_cluster_peer_zterm_envelope__ticket_resolved -->|allows| PCIRC_S9ProviderErrorIntakePlan
    PERM_cluster_peer_zterm_envelope__workspace_sync -->|allows| PCIRC_S9ProviderErrorIntakePlan
    PERM_human_http_api__ticket__ -->|allows| PCIRC_S9ProviderErrorIntakePlan
    PCIRC_S3TicketCreateAdmission["S3TicketCreateAdmission (Pure)"]
    PERM_any_kernel_tool__ticket__ -->|allows| PCIRC_S3TicketCreateAdmission
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_DISPATCH_PROTOC -->|allows| PCIRC_S3TicketCreateAdmission
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_REPORT_PROTOCOL -->|allows| PCIRC_S3TicketCreateAdmission
    PERM_cluster_peer_zterm_envelope__ticket_create -->|allows| PCIRC_S3TicketCreateAdmission
    PERM_cluster_peer_zterm_envelope__ticket_rejected -->|allows| PCIRC_S3TicketCreateAdmission
    PERM_cluster_peer_zterm_envelope__ticket_resolved -->|allows| PCIRC_S3TicketCreateAdmission
    PERM_human_http_api__ticket__ -->|allows| PCIRC_S3TicketCreateAdmission
    PCIRC_S3TicketDispatch["S3TicketDispatch (Pure)"]
    PERM_any_kernel_tool__ticket__ -->|allows| PCIRC_S3TicketDispatch
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_DISPATCH_PROTOC -->|allows| PCIRC_S3TicketDispatch
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_REPORT_PROTOCOL -->|allows| PCIRC_S3TicketDispatch
    PERM_cluster_peer_zterm_envelope__ticket_create -->|allows| PCIRC_S3TicketDispatch
    PERM_cluster_peer_zterm_envelope__ticket_rejected -->|allows| PCIRC_S3TicketDispatch
    PERM_cluster_peer_zterm_envelope__ticket_resolved -->|allows| PCIRC_S3TicketDispatch
    PERM_human_http_api__ticket__ -->|allows| PCIRC_S3TicketDispatch
    PCIRC_S3TicketSettlement["S3TicketSettlement (Pure)"]
    PERM_any_kernel_tool__ticket__ -->|allows| PCIRC_S3TicketSettlement
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_DISPATCH_PROTOC -->|allows| PCIRC_S3TicketSettlement
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_REPORT_PROTOCOL -->|allows| PCIRC_S3TicketSettlement
    PERM_cluster_peer_zterm_envelope__ticket_create -->|allows| PCIRC_S3TicketSettlement
    PERM_cluster_peer_zterm_envelope__ticket_rejected -->|allows| PCIRC_S3TicketSettlement
    PERM_cluster_peer_zterm_envelope__ticket_resolved -->|allows| PCIRC_S3TicketSettlement
    PERM_human_http_api__ticket__ -->|allows| PCIRC_S3TicketSettlement
    PCIRC_S3InFlightTicketIdsPlan["S3InFlightTicketIdsPlan (Pure)"]
    PERM_any_kernel_tool__ticket__ -->|allows| PCIRC_S3InFlightTicketIdsPlan
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_DISPATCH_PROTOC -->|allows| PCIRC_S3InFlightTicketIdsPlan
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_REPORT_PROTOCOL -->|allows| PCIRC_S3InFlightTicketIdsPlan
    PERM_cluster_peer_zterm_envelope__ticket_create -->|allows| PCIRC_S3InFlightTicketIdsPlan
    PERM_cluster_peer_zterm_envelope__ticket_rejected -->|allows| PCIRC_S3InFlightTicketIdsPlan
    PERM_cluster_peer_zterm_envelope__ticket_resolved -->|allows| PCIRC_S3InFlightTicketIdsPlan
    PERM_human_http_api__ticket__ -->|allows| PCIRC_S3InFlightTicketIdsPlan
    PCIRC_S4TaskCloseTurn["S4TaskCloseTurn (Pure)"]
    PERM____deny -->|allows| PCIRC_S4TaskCloseTurn
    PERM_any_kernel_tool__task__ -->|allows| PCIRC_S4TaskCloseTurn
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S4TaskCloseTurn
    PERM_external_acp_acp_jsonrpc__ha_tasks_list -->|allows| PCIRC_S4TaskCloseTurn
    PERM_http_client_http_gateway___api_tasks -->|allows| PCIRC_S4TaskCloseTurn
    PERM_http_client_http_gateway___api_tasks__id_ -->|allows| PCIRC_S4TaskCloseTurn
    PERM_http_client_http_gateway___api_tasks__id__journal -->|allows| PCIRC_S4TaskCloseTurn
    PERM_http_client_http_gateway___api_tasks__id__kernel_tool -->|allows| PCIRC_S4TaskCloseTurn
    PERM_http_client_http_gateway___api_tasks__id__steer -->|allows| PCIRC_S4TaskCloseTurn
    PERM_human_http_api__task__ -->|allows| PCIRC_S4TaskCloseTurn
    PERM_human_http_query__task__ -->|allows| PCIRC_S4TaskCloseTurn
    PERM_law_implicit_no_self_close_implicit__agent -->|allows| PCIRC_S4TaskCloseTurn
    PCIRC_S4TaskCreateAdmission["S4TaskCreateAdmission (Pure)"]
    PERM____deny -->|allows| PCIRC_S4TaskCreateAdmission
    PERM_any_kernel_tool__task__ -->|allows| PCIRC_S4TaskCreateAdmission
    PERM_external_acp_acp_jsonrpc__ha_tasks_list -->|allows| PCIRC_S4TaskCreateAdmission
    PERM_http_client_http_gateway___api_tasks -->|allows| PCIRC_S4TaskCreateAdmission
    PERM_http_client_http_gateway___api_tasks__id_ -->|allows| PCIRC_S4TaskCreateAdmission
    PERM_http_client_http_gateway___api_tasks__id__journal -->|allows| PCIRC_S4TaskCreateAdmission
    PERM_http_client_http_gateway___api_tasks__id__kernel_tool -->|allows| PCIRC_S4TaskCreateAdmission
    PERM_http_client_http_gateway___api_tasks__id__steer -->|allows| PCIRC_S4TaskCreateAdmission
    PERM_human_http_api__task__ -->|allows| PCIRC_S4TaskCreateAdmission
    PERM_human_http_query__task__ -->|allows| PCIRC_S4TaskCreateAdmission
    PCIRC_S4DeadUpstreamAuditDispatch["S4DeadUpstreamAuditDispatch (Pure)"]
    PERM____deny -->|allows| PCIRC_S4DeadUpstreamAuditDispatch
    PCIRC_S4DeadUpstreamCleanupHandoff["S4DeadUpstreamCleanupHandoff (Pure)"]
    PERM____deny -->|allows| PCIRC_S4DeadUpstreamCleanupHandoff
    PCIRC_S4TaskMutation["S4TaskMutation (Pure)"]
    PERM____deny -->|allows| PCIRC_S4TaskMutation
    PERM_any_kernel_tool__task__ -->|allows| PCIRC_S4TaskMutation
    PERM_external_acp_acp_jsonrpc__ha_tasks_list -->|allows| PCIRC_S4TaskMutation
    PERM_http_client_http_gateway___api_tasks -->|allows| PCIRC_S4TaskMutation
    PERM_http_client_http_gateway___api_tasks__id_ -->|allows| PCIRC_S4TaskMutation
    PERM_http_client_http_gateway___api_tasks__id__journal -->|allows| PCIRC_S4TaskMutation
    PERM_http_client_http_gateway___api_tasks__id__kernel_tool -->|allows| PCIRC_S4TaskMutation
    PERM_http_client_http_gateway___api_tasks__id__steer -->|allows| PCIRC_S4TaskMutation
    PERM_human_http_api__task__ -->|allows| PCIRC_S4TaskMutation
    PERM_human_http_query__task__ -->|allows| PCIRC_S4TaskMutation
    PCIRC_S4TaskCloseSettlementPlan["S4TaskCloseSettlementPlan (Pure)"]
    PERM____deny -->|allows| PCIRC_S4TaskCloseSettlementPlan
    PERM_any_kernel_tool__task__ -->|allows| PCIRC_S4TaskCloseSettlementPlan
    PERM_external_acp_acp_jsonrpc__ha_tasks_list -->|allows| PCIRC_S4TaskCloseSettlementPlan
    PERM_http_client_http_gateway___api_tasks -->|allows| PCIRC_S4TaskCloseSettlementPlan
    PERM_http_client_http_gateway___api_tasks__id_ -->|allows| PCIRC_S4TaskCloseSettlementPlan
    PERM_http_client_http_gateway___api_tasks__id__journal -->|allows| PCIRC_S4TaskCloseSettlementPlan
    PERM_http_client_http_gateway___api_tasks__id__kernel_tool -->|allows| PCIRC_S4TaskCloseSettlementPlan
    PERM_http_client_http_gateway___api_tasks__id__steer -->|allows| PCIRC_S4TaskCloseSettlementPlan
    PERM_human_http_api__task__ -->|allows| PCIRC_S4TaskCloseSettlementPlan
    PERM_human_http_query__task__ -->|allows| PCIRC_S4TaskCloseSettlementPlan
    PERM_law_implicit_no_self_close_implicit__agent -->|allows| PCIRC_S4TaskCloseSettlementPlan
    PCIRC_S2StorageRetentionSweepPlan["S2StorageRetentionSweepPlan (Pure)"]
    PERM____deny -->|allows| PCIRC_S2StorageRetentionSweepPlan
    PCIRC_S4SwarmTaskSpawn["S4SwarmTaskSpawn (Pure)"]
    PERM____deny -->|allows| PCIRC_S4SwarmTaskSpawn
    PERM_any_kernel_tool__task__ -->|allows| PCIRC_S4SwarmTaskSpawn
    PERM_external_acp_acp_jsonrpc__ha_tasks_list -->|allows| PCIRC_S4SwarmTaskSpawn
    PERM_http_client_http_gateway___api_tasks -->|allows| PCIRC_S4SwarmTaskSpawn
    PERM_http_client_http_gateway___api_tasks__id_ -->|allows| PCIRC_S4SwarmTaskSpawn
    PERM_http_client_http_gateway___api_tasks__id__journal -->|allows| PCIRC_S4SwarmTaskSpawn
    PERM_http_client_http_gateway___api_tasks__id__kernel_tool -->|allows| PCIRC_S4SwarmTaskSpawn
    PERM_http_client_http_gateway___api_tasks__id__steer -->|allows| PCIRC_S4SwarmTaskSpawn
    PERM_human_http_api__task__ -->|allows| PCIRC_S4SwarmTaskSpawn
    PERM_human_http_query__task__ -->|allows| PCIRC_S4SwarmTaskSpawn
    PCIRC_S4TaskWakeup["S4TaskWakeup (Pure)"]
    PERM____deny -->|allows| PCIRC_S4TaskWakeup
    PERM_any_kernel_tool__task__ -->|allows| PCIRC_S4TaskWakeup
    PERM_external_acp_acp_jsonrpc__ha_tasks_list -->|allows| PCIRC_S4TaskWakeup
    PERM_http_client_http_gateway___api_tasks -->|allows| PCIRC_S4TaskWakeup
    PERM_http_client_http_gateway___api_tasks__id_ -->|allows| PCIRC_S4TaskWakeup
    PERM_http_client_http_gateway___api_tasks__id__journal -->|allows| PCIRC_S4TaskWakeup
    PERM_http_client_http_gateway___api_tasks__id__kernel_tool -->|allows| PCIRC_S4TaskWakeup
    PERM_http_client_http_gateway___api_tasks__id__steer -->|allows| PCIRC_S4TaskWakeup
    PERM_human_http_api__task__ -->|allows| PCIRC_S4TaskWakeup
    PERM_human_http_query__task__ -->|allows| PCIRC_S4TaskWakeup
    PCIRC_S5ToolSandboxPlan["S5ToolSandboxPlan (Pure)"]
    PERM____deny -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__android__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__approval__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__ask__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__board__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__browser__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__bug__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__charter__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__checkpoint__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__cluster__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__code__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__comm__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__cua__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__desktop__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__edge__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__escalate__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__evo__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__exec__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__file__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__fs__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__gov__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__image__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__inbox__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__ledger__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__mcp__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__media__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__memory__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__mobile__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__node__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__patrol__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__permission__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__plan__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__plugin__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__policy__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__qqbot__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__remote__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__review__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__schedule__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__scope__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__session__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__swarm__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__task__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__tech_master__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__ticket__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__timer__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__tool__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__upgrade__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__user__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__vault__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__vdag__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__vscreen__ -->|allows| PCIRC_S5ToolSandboxPlan
    PERM_any_kernel_tool__workspace__ -->|allows| PCIRC_S5ToolSandboxPlan
    PCIRC_S5AgyContextPreparationPlan["S5AgyContextPreparationPlan (Pure)"]
    PERM____deny -->|allows| PCIRC_S5AgyContextPreparationPlan
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5AgyContextPreparationPlan
    PCIRC_S5LocalBrowserStrategyPlan["S5LocalBrowserStrategyPlan (Pure)"]
    PERM____deny -->|allows| PCIRC_S5LocalBrowserStrategyPlan
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5LocalBrowserStrategyPlan
    PCIRC_S5StaticSystemPromptPlan["S5StaticSystemPromptPlan (Pure)"]
    PERM____deny -->|allows| PCIRC_S5StaticSystemPromptPlan
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5StaticSystemPromptPlan
    PCIRC_S5TurnContextPrefixAndResumePlan["S5TurnContextPrefixAndResumePlan (Pure)"]
    PERM____deny -->|allows| PCIRC_S5TurnContextPrefixAndResumePlan
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5TurnContextPrefixAndResumePlan
    PCIRC_S5CheckpointRotationCommitPlan["S5CheckpointRotationCommitPlan (Pure)"]
    PERM____deny -->|allows| PCIRC_S5CheckpointRotationCommitPlan
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5CheckpointRotationCommitPlan
    PCIRC_S5StepContextBudgetPlan["S5StepContextBudgetPlan (Pure)"]
    PERM____deny -->|allows| PCIRC_S5StepContextBudgetPlan
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5StepContextBudgetPlan
    PCIRC_S5TurnContextTailProjectionPlan["S5TurnContextTailProjectionPlan (Pure)"]
    PERM____deny -->|allows| PCIRC_S5TurnContextTailProjectionPlan
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5TurnContextTailProjectionPlan
    PCIRC_S5OwnershipReturnSettlement["S5OwnershipReturnSettlement (Pure)"]
    PERM____deny -->|allows| PCIRC_S5OwnershipReturnSettlement
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5OwnershipReturnSettlement
    PCIRC_S5HybridPeerHandoffSettlement["S5HybridPeerHandoffSettlement (Pure)"]
    PERM____deny -->|allows| PCIRC_S5HybridPeerHandoffSettlement
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5HybridPeerHandoffSettlement
    PERM_cluster_peer_zterm_envelope__CLUSTER_PROTOCOL_VERSION -->|allows| PCIRC_S5HybridPeerHandoffSettlement
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_DISPATCH_PROTOC -->|allows| PCIRC_S5HybridPeerHandoffSettlement
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_REPORT_PROTOCOL -->|allows| PCIRC_S5HybridPeerHandoffSettlement
    PERM_cluster_peer_zterm_envelope__ZTERM_HTTP_REQ_TOPIC -->|allows| PCIRC_S5HybridPeerHandoffSettlement
    PERM_cluster_peer_zterm_envelope__ZTERM_HTTP_RESP_TOPIC -->|allows| PCIRC_S5HybridPeerHandoffSettlement
    PERM_cluster_peer_zterm_envelope__ZTERM_SSE_EVENT_TOPIC -->|allows| PCIRC_S5HybridPeerHandoffSettlement
    PERM_cluster_peer_zterm_envelope__ZTERM_SSE_SUB_TOPIC -->|allows| PCIRC_S5HybridPeerHandoffSettlement
    PERM_cluster_peer_zterm_envelope__ZTERM_UDP_ANSWER_TOPIC -->|allows| PCIRC_S5HybridPeerHandoffSettlement
    PERM_cluster_peer_zterm_envelope__ZTERM_UDP_OFFER_TOPIC -->|allows| PCIRC_S5HybridPeerHandoffSettlement
    PERM_cluster_peer_zterm_envelope__comm_send -->|allows| PCIRC_S5HybridPeerHandoffSettlement
    PERM_cluster_peer_zterm_envelope__provider_error -->|allows| PCIRC_S5HybridPeerHandoffSettlement
    PERM_cluster_peer_zterm_envelope__qqbot_inbound -->|allows| PCIRC_S5HybridPeerHandoffSettlement
    PERM_cluster_peer_zterm_envelope__qqbot_send -->|allows| PCIRC_S5HybridPeerHandoffSettlement
    PERM_cluster_peer_zterm_envelope__remote_ask_ceo -->|allows| PCIRC_S5HybridPeerHandoffSettlement
    PERM_cluster_peer_zterm_envelope__ticket_create -->|allows| PCIRC_S5HybridPeerHandoffSettlement
    PERM_cluster_peer_zterm_envelope__ticket_rejected -->|allows| PCIRC_S5HybridPeerHandoffSettlement
    PERM_cluster_peer_zterm_envelope__ticket_resolved -->|allows| PCIRC_S5HybridPeerHandoffSettlement
    PERM_cluster_peer_zterm_envelope__workspace_sync -->|allows| PCIRC_S5HybridPeerHandoffSettlement
    PCIRC_S5PiRpcTurnSettlement["S5PiRpcTurnSettlement (Pure)"]
    PERM____deny -->|allows| PCIRC_S5PiRpcTurnSettlement
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5PiRpcTurnSettlement
    PCIRC_S5DelegatedTurnFinishPlan["S5DelegatedTurnFinishPlan (Pure)"]
    PERM____deny -->|allows| PCIRC_S5DelegatedTurnFinishPlan
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5DelegatedTurnFinishPlan
    PERM_law_implicit_no_self_close_implicit__agent -->|allows| PCIRC_S5DelegatedTurnFinishPlan
    PCIRC_S5TurnEndJournalMutationPlan["S5TurnEndJournalMutationPlan (Pure)"]
    PERM____deny -->|allows| PCIRC_S5TurnEndJournalMutationPlan
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5TurnEndJournalMutationPlan
    PERM_law_implicit_no_self_close_implicit__agent -->|allows| PCIRC_S5TurnEndJournalMutationPlan
    PCIRC_S5DelegatedOutcomeNoticePlan["S5DelegatedOutcomeNoticePlan (Pure)"]
    PERM____deny -->|allows| PCIRC_S5DelegatedOutcomeNoticePlan
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5DelegatedOutcomeNoticePlan
    PERM_law_implicit_no_self_close_implicit__agent -->|allows| PCIRC_S5DelegatedOutcomeNoticePlan
    PCIRC_S5TurnEndPostCommitPlan["S5TurnEndPostCommitPlan (Pure)"]
    PERM____deny -->|allows| PCIRC_S5TurnEndPostCommitPlan
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5TurnEndPostCommitPlan
    PERM_law_implicit_no_self_close_implicit__agent -->|allows| PCIRC_S5TurnEndPostCommitPlan
    PCIRC_S5StreamAttemptAdjudicator["S5StreamAttemptAdjudicator (Pure)"]
    PERM____deny -->|allows| PCIRC_S5StreamAttemptAdjudicator
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5StreamAttemptAdjudicator
    PCIRC_S5StreamStepOutputAdjudicator["S5StreamStepOutputAdjudicator (Pure)"]
    PERM____deny -->|allows| PCIRC_S5StreamStepOutputAdjudicator
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5StreamStepOutputAdjudicator
    PCIRC_S5StreamStepErrorAdjudicator["S5StreamStepErrorAdjudicator (Pure)"]
    PERM____deny -->|allows| PCIRC_S5StreamStepErrorAdjudicator
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5StreamStepErrorAdjudicator
    PCIRC_S5CheckpointRotationResponse["S5CheckpointRotationResponse (Pure)"]
    PERM____deny -->|allows| PCIRC_S5CheckpointRotationResponse
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5CheckpointRotationResponse
    PCIRC_S5ReviewAcceptance["S5ReviewAcceptance (Pure)"]
    PERM____deny -->|allows| PCIRC_S5ReviewAcceptance
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5ReviewAcceptance
    PCIRC_S5ReviewTierPlan["S5ReviewTierPlan (Pure)"]
    PERM____deny -->|allows| PCIRC_S5ReviewTierPlan
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5ReviewTierPlan
    PCIRC_S5ExplicitSessionConclusionPlan["S5ExplicitSessionConclusionPlan (Pure)"]
    PERM____deny -->|allows| PCIRC_S5ExplicitSessionConclusionPlan
    PERM_Explicit____deny -->|allows| PCIRC_S5ExplicitSessionConclusionPlan
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5ExplicitSessionConclusionPlan
    PERM_law_acp_explicit_target_only_external_acp__acp -->|allows| PCIRC_S5ExplicitSessionConclusionPlan
    PCIRC_S5TicketDeliveryAcceptancePlan["S5TicketDeliveryAcceptancePlan (Pure)"]
    PERM____deny -->|allows| PCIRC_S5TicketDeliveryAcceptancePlan
    PERM_any_kernel_tool__ticket__ -->|allows| PCIRC_S5TicketDeliveryAcceptancePlan
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5TicketDeliveryAcceptancePlan
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_DISPATCH_PROTOC -->|allows| PCIRC_S5TicketDeliveryAcceptancePlan
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_REPORT_PROTOCOL -->|allows| PCIRC_S5TicketDeliveryAcceptancePlan
    PERM_cluster_peer_zterm_envelope__ticket_create -->|allows| PCIRC_S5TicketDeliveryAcceptancePlan
    PERM_cluster_peer_zterm_envelope__ticket_rejected -->|allows| PCIRC_S5TicketDeliveryAcceptancePlan
    PERM_cluster_peer_zterm_envelope__ticket_resolved -->|allows| PCIRC_S5TicketDeliveryAcceptancePlan
    PERM_human_http_api__ticket__ -->|allows| PCIRC_S5TicketDeliveryAcceptancePlan
    PCIRC_S5CascadeCloseChildrenPlan["S5CascadeCloseChildrenPlan (Pure)"]
    PERM____deny -->|allows| PCIRC_S5CascadeCloseChildrenPlan
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5CascadeCloseChildrenPlan
    PERM_law_implicit_no_self_close_implicit__agent -->|allows| PCIRC_S5CascadeCloseChildrenPlan
    PCIRC_S5StreamStepRoute["S5StreamStepRoute (Pure)"]
    PERM____deny -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__android__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__approval__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__ask__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__board__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__browser__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__bug__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__charter__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__checkpoint__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__cluster__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__code__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__comm__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__cua__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__desktop__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__edge__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__escalate__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__evo__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__exec__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__file__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__fs__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__gov__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__image__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__inbox__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__ledger__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__mcp__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__media__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__memory__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__mobile__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__node__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__patrol__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__permission__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__plan__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__plugin__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__policy__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__qqbot__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__remote__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__review__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__schedule__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__scope__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__session__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__swarm__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__task__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__tech_master__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__ticket__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__timer__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__tool__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__upgrade__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__user__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__vault__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__vdag__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__vscreen__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_any_kernel_tool__workspace__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_cluster_peer_zterm_envelope__CLUSTER_PROTOCOL_VERSION -->|allows| PCIRC_S5StreamStepRoute
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_DISPATCH_PROTOC -->|allows| PCIRC_S5StreamStepRoute
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_REPORT_PROTOCOL -->|allows| PCIRC_S5StreamStepRoute
    PERM_cluster_peer_zterm_envelope__ZTERM_HTTP_REQ_TOPIC -->|allows| PCIRC_S5StreamStepRoute
    PERM_cluster_peer_zterm_envelope__ZTERM_HTTP_RESP_TOPIC -->|allows| PCIRC_S5StreamStepRoute
    PERM_cluster_peer_zterm_envelope__ZTERM_SSE_EVENT_TOPIC -->|allows| PCIRC_S5StreamStepRoute
    PERM_cluster_peer_zterm_envelope__ZTERM_SSE_SUB_TOPIC -->|allows| PCIRC_S5StreamStepRoute
    PERM_cluster_peer_zterm_envelope__ZTERM_UDP_ANSWER_TOPIC -->|allows| PCIRC_S5StreamStepRoute
    PERM_cluster_peer_zterm_envelope__ZTERM_UDP_OFFER_TOPIC -->|allows| PCIRC_S5StreamStepRoute
    PERM_cluster_peer_zterm_envelope__comm_send -->|allows| PCIRC_S5StreamStepRoute
    PERM_cluster_peer_zterm_envelope__provider_error -->|allows| PCIRC_S5StreamStepRoute
    PERM_cluster_peer_zterm_envelope__qqbot_inbound -->|allows| PCIRC_S5StreamStepRoute
    PERM_cluster_peer_zterm_envelope__qqbot_send -->|allows| PCIRC_S5StreamStepRoute
    PERM_cluster_peer_zterm_envelope__remote_ask_ceo -->|allows| PCIRC_S5StreamStepRoute
    PERM_cluster_peer_zterm_envelope__ticket_create -->|allows| PCIRC_S5StreamStepRoute
    PERM_cluster_peer_zterm_envelope__ticket_rejected -->|allows| PCIRC_S5StreamStepRoute
    PERM_cluster_peer_zterm_envelope__ticket_resolved -->|allows| PCIRC_S5StreamStepRoute
    PERM_cluster_peer_zterm_envelope__workspace_sync -->|allows| PCIRC_S5StreamStepRoute
    PERM_external_acp_acp_jsonrpc__ha_approval_resolve -->|allows| PCIRC_S5StreamStepRoute
    PERM_external_acp_acp_jsonrpc__ha_cluster_status -->|allows| PCIRC_S5StreamStepRoute
    PERM_external_acp_acp_jsonrpc__ha_meta -->|allows| PCIRC_S5StreamStepRoute
    PERM_external_acp_acp_jsonrpc__ha_tasks_list -->|allows| PCIRC_S5StreamStepRoute
    PERM_external_acp_acp_jsonrpc__initialize -->|allows| PCIRC_S5StreamStepRoute
    PERM_external_acp_acp_jsonrpc__session_cancel -->|allows| PCIRC_S5StreamStepRoute
    PERM_external_acp_acp_jsonrpc__session_load -->|allows| PCIRC_S5StreamStepRoute
    PERM_external_acp_acp_jsonrpc__session_new -->|allows| PCIRC_S5StreamStepRoute
    PERM_external_acp_acp_jsonrpc__session_permission_response -->|allows| PCIRC_S5StreamStepRoute
    PERM_external_acp_acp_jsonrpc__session_prompt -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___ -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___acp -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___acp_events -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_agents__key__debug_context -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_agents__key__paths -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_agents__key__state -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_android_a11y_action -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_android_a11y_status -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_android_browser_op -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_android_browser_search -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_android_browser_status -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_android_device_security -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_android_sandbox_exec -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_android_sandbox_mirror -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_android_sandbox_reset -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_android_sandbox_status -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_android_sandbox_toggle -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_android_storage_policy -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_android_storage_cleanup -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_android_storage_list -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_android_storage_read -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_android_storage_usage -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_approvals_inbox -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_browser_frame -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_browser_input -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_browser_nodes -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_browser_op -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_browser_takeover_intent -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_bugs -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_chat -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_chat_history -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_chat_sessions_search -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_checkpoints_backfill_three_t -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_cluster_envelope -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_cluster_provider_error -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_daemon_releases_artifacts -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_daemon_releases_artifacts__o -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_daemon_releases_download__os -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_daemon_releases_ui_bundle -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_daemon_update_notify -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_daemon_update_pull -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_daemon_update_stage -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_daemon_update_status -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_daemon_upgrade -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_designs__design_id__document -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_events -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_health -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_liveness -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_mcp_event_subscriptions -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_mcp_event_subscriptions__id_ -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_mcp_event_subscriptions__id_ -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_mcp_event_subscriptions__id_ -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_mcp_external_candidates -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_mcp_import -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_mcp_servers -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_mcp_servers__name_ -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_mcp_servers__name__events -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_mcp_servers__name__probe -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_mcp_webhooks__subscription_i -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_memory_pending -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_meta -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_nodes -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_nodes_metrics -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_nodes_upgrade_all -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_nodes__node_id__proxy___rest -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_nodes__node_id__upgrade -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_op__resource___id_ -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_patrol_events -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_patrol__project_id__receive -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_projects__project_id__swarm_ -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_providers -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_providers_health -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_qqbot_inbound -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_query__resource___view_ -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_runtime_status -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_safety_guard -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_skills -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_state_snapshot -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_stats_usage -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_system_metrics -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_system_ui_schema -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_tasks -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_tasks__id_ -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_tasks__id__journal -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_tasks__id__kernel_tool -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_tasks__id__steer -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_vscreen_act -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_vscreen_create -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_vscreen_destroy -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_vscreen_launch -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_vscreen_observe -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_vscreen_status -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_workspaces -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_zterm_exec -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_zterm_login -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_zterm_logout -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_zterm_machines -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_zterm_peer_exec -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___api_zterm_status -->|allows| PCIRC_S5StreamStepRoute
    PERM_http_client_http_gateway___updates__file_ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__agent__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__approval_inbox__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__bug__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__chat_queue__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__cluster__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__config__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__connection_route__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__daemon__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__design__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__fs__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__hot_override__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__mcp__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__memory__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__memory_conflict__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__node__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__patrol__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__plugin__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__project__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__provider__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__qqbot__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__runtime__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__stats__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__storage__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__system__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__task__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__ticket__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__upgrade__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__vault__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__workspace__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_api__zterm__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_query__agent__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_query__bedrock__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_query__chat__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_query__checkpoint__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_query__cluster__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_query__connection_route__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_query__daemon__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_query__design__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_query__fs__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_query__hot_override__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_query__memory__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_query__patrol__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_query__plugin__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_query__project__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_query__provider__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_query__qqbot__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_query__runtime__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_query__storage__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_query__task__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_query__tech_master_evolution__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_query__upgrade__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_query__vault__ -->|allows| PCIRC_S5StreamStepRoute
    PERM_human_http_query__zterm__ -->|allows| PCIRC_S5StreamStepRoute
    PCIRC_S5TaskPathReviewTierPlan["S5TaskPathReviewTierPlan (Pure)"]
    PERM____deny -->|allows| PCIRC_S5TaskPathReviewTierPlan
    PERM_any_kernel_tool__task__ -->|allows| PCIRC_S5TaskPathReviewTierPlan
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5TaskPathReviewTierPlan
    PERM_external_acp_acp_jsonrpc__ha_tasks_list -->|allows| PCIRC_S5TaskPathReviewTierPlan
    PERM_http_client_http_gateway___api_tasks -->|allows| PCIRC_S5TaskPathReviewTierPlan
    PERM_http_client_http_gateway___api_tasks__id_ -->|allows| PCIRC_S5TaskPathReviewTierPlan
    PERM_http_client_http_gateway___api_tasks__id__journal -->|allows| PCIRC_S5TaskPathReviewTierPlan
    PERM_http_client_http_gateway___api_tasks__id__kernel_tool -->|allows| PCIRC_S5TaskPathReviewTierPlan
    PERM_http_client_http_gateway___api_tasks__id__steer -->|allows| PCIRC_S5TaskPathReviewTierPlan
    PERM_human_http_api__task__ -->|allows| PCIRC_S5TaskPathReviewTierPlan
    PERM_human_http_query__task__ -->|allows| PCIRC_S5TaskPathReviewTierPlan
    PCIRC_S5ToolExecGate["S5ToolExecGate (Pure)"]
    PERM____deny -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__android__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__approval__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__ask__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__board__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__browser__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__bug__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__charter__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__checkpoint__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__cluster__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__code__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__comm__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__cua__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__desktop__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__edge__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__escalate__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__evo__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__exec__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__file__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__fs__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__gov__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__image__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__inbox__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__ledger__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__mcp__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__media__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__memory__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__mobile__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__node__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__patrol__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__permission__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__plan__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__plugin__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__policy__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__qqbot__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__remote__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__review__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__schedule__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__scope__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__session__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__swarm__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__task__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__tech_master__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__ticket__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__timer__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__tool__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__upgrade__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__user__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__vault__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__vdag__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__vscreen__ -->|allows| PCIRC_S5ToolExecGate
    PERM_any_kernel_tool__workspace__ -->|allows| PCIRC_S5ToolExecGate
    PCIRC_S6ApprovalResolutionPlan["S6ApprovalResolutionPlan (Pure)"]
    PERM____deny -->|allows| PCIRC_S6ApprovalResolutionPlan
    PERM_Auditor____deny -->|allows| PCIRC_S6ApprovalResolutionPlan
    PERM_Ceo____deny -->|allows| PCIRC_S6ApprovalResolutionPlan
    PERM_Explicit____deny -->|allows| PCIRC_S6ApprovalResolutionPlan
    PERM_Implicit____deny -->|allows| PCIRC_S6ApprovalResolutionPlan
    PERM_Memory____deny -->|allows| PCIRC_S6ApprovalResolutionPlan
    PERM_Patrol____deny -->|allows| PCIRC_S6ApprovalResolutionPlan
    PERM_TechMaster____deny -->|allows| PCIRC_S6ApprovalResolutionPlan
    PERM_any_kernel_tool__approval__ -->|allows| PCIRC_S6ApprovalResolutionPlan
    PERM_external_acp_acp_jsonrpc__ha_approval_resolve -->|allows| PCIRC_S6ApprovalResolutionPlan
    PERM_http_client_http_gateway___api_approvals_inbox -->|allows| PCIRC_S6ApprovalResolutionPlan
    PERM_human_http_api__approval_inbox__ -->|allows| PCIRC_S6ApprovalResolutionPlan
    PCIRC_S6ChatIntakeRoute["S6ChatIntakeRoute (Pure)"]
    PERM_any_kernel_tool__android__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__approval__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__ask__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__board__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__browser__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__bug__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__charter__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__checkpoint__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__cluster__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__code__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__comm__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__cua__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__desktop__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__edge__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__escalate__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__evo__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__exec__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__file__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__fs__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__gov__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__image__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__inbox__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__ledger__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__mcp__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__media__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__memory__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__mobile__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__node__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__patrol__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__permission__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__plan__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__plugin__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__policy__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__qqbot__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__remote__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__review__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__schedule__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__scope__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__session__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__swarm__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__task__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__tech_master__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__ticket__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__timer__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__tool__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__upgrade__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__user__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__vault__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__vdag__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__vscreen__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_any_kernel_tool__workspace__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_cluster_peer_zterm_envelope__CLUSTER_PROTOCOL_VERSION -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_DISPATCH_PROTOC -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_REPORT_PROTOCOL -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_cluster_peer_zterm_envelope__ZTERM_HTTP_REQ_TOPIC -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_cluster_peer_zterm_envelope__ZTERM_HTTP_RESP_TOPIC -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_cluster_peer_zterm_envelope__ZTERM_SSE_EVENT_TOPIC -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_cluster_peer_zterm_envelope__ZTERM_SSE_SUB_TOPIC -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_cluster_peer_zterm_envelope__ZTERM_UDP_ANSWER_TOPIC -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_cluster_peer_zterm_envelope__ZTERM_UDP_OFFER_TOPIC -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_cluster_peer_zterm_envelope__comm_send -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_cluster_peer_zterm_envelope__provider_error -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_cluster_peer_zterm_envelope__qqbot_inbound -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_cluster_peer_zterm_envelope__qqbot_send -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_cluster_peer_zterm_envelope__remote_ask_ceo -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_cluster_peer_zterm_envelope__ticket_create -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_cluster_peer_zterm_envelope__ticket_rejected -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_cluster_peer_zterm_envelope__ticket_resolved -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_cluster_peer_zterm_envelope__workspace_sync -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_external_acp_acp_jsonrpc__ha_approval_resolve -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_external_acp_acp_jsonrpc__ha_cluster_status -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_external_acp_acp_jsonrpc__ha_meta -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_external_acp_acp_jsonrpc__ha_tasks_list -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_external_acp_acp_jsonrpc__initialize -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_external_acp_acp_jsonrpc__session_cancel -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_external_acp_acp_jsonrpc__session_load -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_external_acp_acp_jsonrpc__session_new -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_external_acp_acp_jsonrpc__session_permission_response -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_external_acp_acp_jsonrpc__session_prompt -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___acp -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___acp_events -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_agents__key__debug_context -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_agents__key__paths -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_agents__key__state -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_android_a11y_action -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_android_a11y_status -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_android_browser_op -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_android_browser_search -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_android_browser_status -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_android_device_security -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_android_sandbox_exec -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_android_sandbox_mirror -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_android_sandbox_reset -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_android_sandbox_status -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_android_sandbox_toggle -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_android_storage_policy -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_android_storage_cleanup -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_android_storage_list -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_android_storage_read -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_android_storage_usage -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_approvals_inbox -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_browser_frame -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_browser_input -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_browser_nodes -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_browser_op -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_browser_takeover_intent -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_bugs -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_chat -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_chat_history -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_chat_sessions_search -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_checkpoints_backfill_three_t -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_cluster_envelope -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_cluster_provider_error -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_daemon_releases_artifacts -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_daemon_releases_artifacts__o -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_daemon_releases_download__os -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_daemon_releases_ui_bundle -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_daemon_update_notify -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_daemon_update_pull -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_daemon_update_stage -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_daemon_update_status -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_daemon_upgrade -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_designs__design_id__document -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_events -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_health -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_liveness -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_mcp_event_subscriptions -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_mcp_event_subscriptions__id_ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_mcp_event_subscriptions__id_ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_mcp_event_subscriptions__id_ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_mcp_external_candidates -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_mcp_import -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_mcp_servers -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_mcp_servers__name_ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_mcp_servers__name__events -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_mcp_servers__name__probe -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_mcp_webhooks__subscription_i -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_memory_pending -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_meta -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_nodes -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_nodes_metrics -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_nodes_upgrade_all -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_nodes__node_id__proxy___rest -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_nodes__node_id__upgrade -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_op__resource___id_ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_patrol_events -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_patrol__project_id__receive -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_projects__project_id__swarm_ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_providers -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_providers_health -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_qqbot_inbound -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_query__resource___view_ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_runtime_status -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_safety_guard -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_skills -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_state_snapshot -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_stats_usage -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_system_metrics -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_system_ui_schema -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_tasks -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_tasks__id_ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_tasks__id__journal -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_tasks__id__kernel_tool -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_tasks__id__steer -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_vscreen_act -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_vscreen_create -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_vscreen_destroy -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_vscreen_launch -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_vscreen_observe -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_vscreen_status -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_workspaces -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_zterm_exec -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_zterm_login -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_zterm_logout -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_zterm_machines -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_zterm_peer_exec -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___api_zterm_status -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_http_client_http_gateway___updates__file_ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__agent__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__approval_inbox__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__bug__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__chat_queue__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__cluster__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__config__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__connection_route__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__daemon__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__design__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__fs__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__hot_override__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__mcp__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__memory__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__memory_conflict__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__node__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__patrol__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__plugin__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__project__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__provider__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__qqbot__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__runtime__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__stats__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__storage__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__system__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__task__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__ticket__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__upgrade__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__vault__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__workspace__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_api__zterm__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_query__agent__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_query__bedrock__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_query__chat__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_query__checkpoint__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_query__cluster__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_query__connection_route__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_query__daemon__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_query__design__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_query__fs__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_query__hot_override__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_query__memory__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_query__patrol__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_query__plugin__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_query__project__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_query__provider__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_query__qqbot__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_query__runtime__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_query__storage__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_query__task__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_query__tech_master_evolution__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_query__upgrade__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_query__vault__ -->|allows| PCIRC_S6ChatIntakeRoute
    PERM_human_http_query__zterm__ -->|allows| PCIRC_S6ChatIntakeRoute
    PCIRC_S7PatrolIngest["S7PatrolIngest (Pure)"]
    PERM_Patrol____deny -->|allows| PCIRC_S7PatrolIngest
    PCIRC_S8MemorySettlement["S8MemorySettlement (Pure)"]
    PERM_Memory____deny -->|allows| PCIRC_S8MemorySettlement
    PERM_law_memory_no_fs_write_memory__agent -->|allows| PCIRC_S8MemorySettlement
    PCIRC_S8MemoryCurationActivationPlan["S8MemoryCurationActivationPlan (Pure)"]
    PERM____deny -->|allows| PCIRC_S8MemoryCurationActivationPlan
    PERM_Auditor____deny -->|allows| PCIRC_S8MemoryCurationActivationPlan
    PERM_Ceo____deny -->|allows| PCIRC_S8MemoryCurationActivationPlan
    PERM_Explicit____deny -->|allows| PCIRC_S8MemoryCurationActivationPlan
    PERM_Implicit____deny -->|allows| PCIRC_S8MemoryCurationActivationPlan
    PERM_Memory____deny -->|allows| PCIRC_S8MemoryCurationActivationPlan
    PERM_Patrol____deny -->|allows| PCIRC_S8MemoryCurationActivationPlan
    PERM_TechMaster____deny -->|allows| PCIRC_S8MemoryCurationActivationPlan
    PERM_any_kernel_tool__approval__ -->|allows| PCIRC_S8MemoryCurationActivationPlan
    PERM_external_acp_acp_jsonrpc__ha_approval_resolve -->|allows| PCIRC_S8MemoryCurationActivationPlan
    PERM_http_client_http_gateway___api_approvals_inbox -->|allows| PCIRC_S8MemoryCurationActivationPlan
    PERM_human_http_api__approval_inbox__ -->|allows| PCIRC_S8MemoryCurationActivationPlan
    PERM_law_memory_no_fs_write_memory__agent -->|allows| PCIRC_S8MemoryCurationActivationPlan
    PCIRC_S8PendingMemoryProjectionAndReviewPlan["S8PendingMemoryProjectionAndReviewPlan (Pure)"]
    PERM____deny -->|allows| PCIRC_S8PendingMemoryProjectionAndReviewPlan
    PERM_Auditor____deny -->|allows| PCIRC_S8PendingMemoryProjectionAndReviewPlan
    PERM_Ceo____deny -->|allows| PCIRC_S8PendingMemoryProjectionAndReviewPlan
    PERM_Explicit____deny -->|allows| PCIRC_S8PendingMemoryProjectionAndReviewPlan
    PERM_Implicit____deny -->|allows| PCIRC_S8PendingMemoryProjectionAndReviewPlan
    PERM_Memory____deny -->|allows| PCIRC_S8PendingMemoryProjectionAndReviewPlan
    PERM_Patrol____deny -->|allows| PCIRC_S8PendingMemoryProjectionAndReviewPlan
    PERM_TechMaster____deny -->|allows| PCIRC_S8PendingMemoryProjectionAndReviewPlan
    PERM_any_kernel_tool__approval__ -->|allows| PCIRC_S8PendingMemoryProjectionAndReviewPlan
    PERM_external_acp_acp_jsonrpc__ha_approval_resolve -->|allows| PCIRC_S8PendingMemoryProjectionAndReviewPlan
    PERM_http_client_http_gateway___api_approvals_inbox -->|allows| PCIRC_S8PendingMemoryProjectionAndReviewPlan
    PERM_human_http_api__approval_inbox__ -->|allows| PCIRC_S8PendingMemoryProjectionAndReviewPlan
    PERM_law_memory_no_fs_write_memory__agent -->|allows| PCIRC_S8PendingMemoryProjectionAndReviewPlan
    PCIRC_S9ClusterRoute["S9ClusterRoute (Pure)"]
    PERM_any_kernel_tool__android__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__approval__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__ask__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__board__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__browser__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__bug__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__charter__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__checkpoint__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__cluster__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__code__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__comm__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__cua__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__desktop__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__edge__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__escalate__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__evo__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__exec__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__file__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__fs__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__gov__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__image__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__inbox__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__ledger__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__mcp__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__media__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__memory__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__mobile__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__node__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__patrol__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__permission__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__plan__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__plugin__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__policy__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__qqbot__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__remote__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__review__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__schedule__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__scope__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__session__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__swarm__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__task__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__tech_master__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__ticket__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__timer__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__tool__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__upgrade__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__user__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__vault__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__vdag__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__vscreen__ -->|allows| PCIRC_S9ClusterRoute
    PERM_any_kernel_tool__workspace__ -->|allows| PCIRC_S9ClusterRoute
    PERM_cluster_peer_zterm_envelope__CLUSTER_PROTOCOL_VERSION -->|allows| PCIRC_S9ClusterRoute
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_DISPATCH_PROTOC -->|allows| PCIRC_S9ClusterRoute
    PERM_cluster_peer_zterm_envelope__CLUSTER_TICKET_REPORT_PROTOCOL -->|allows| PCIRC_S9ClusterRoute
    PERM_cluster_peer_zterm_envelope__ZTERM_HTTP_REQ_TOPIC -->|allows| PCIRC_S9ClusterRoute
    PERM_cluster_peer_zterm_envelope__ZTERM_HTTP_RESP_TOPIC -->|allows| PCIRC_S9ClusterRoute
    PERM_cluster_peer_zterm_envelope__ZTERM_SSE_EVENT_TOPIC -->|allows| PCIRC_S9ClusterRoute
    PERM_cluster_peer_zterm_envelope__ZTERM_SSE_SUB_TOPIC -->|allows| PCIRC_S9ClusterRoute
    PERM_cluster_peer_zterm_envelope__ZTERM_UDP_ANSWER_TOPIC -->|allows| PCIRC_S9ClusterRoute
    PERM_cluster_peer_zterm_envelope__ZTERM_UDP_OFFER_TOPIC -->|allows| PCIRC_S9ClusterRoute
    PERM_cluster_peer_zterm_envelope__comm_send -->|allows| PCIRC_S9ClusterRoute
    PERM_cluster_peer_zterm_envelope__provider_error -->|allows| PCIRC_S9ClusterRoute
    PERM_cluster_peer_zterm_envelope__qqbot_inbound -->|allows| PCIRC_S9ClusterRoute
    PERM_cluster_peer_zterm_envelope__qqbot_send -->|allows| PCIRC_S9ClusterRoute
    PERM_cluster_peer_zterm_envelope__remote_ask_ceo -->|allows| PCIRC_S9ClusterRoute
    PERM_cluster_peer_zterm_envelope__ticket_create -->|allows| PCIRC_S9ClusterRoute
    PERM_cluster_peer_zterm_envelope__ticket_rejected -->|allows| PCIRC_S9ClusterRoute
    PERM_cluster_peer_zterm_envelope__ticket_resolved -->|allows| PCIRC_S9ClusterRoute
    PERM_cluster_peer_zterm_envelope__workspace_sync -->|allows| PCIRC_S9ClusterRoute
    PERM_external_acp_acp_jsonrpc__ha_approval_resolve -->|allows| PCIRC_S9ClusterRoute
    PERM_external_acp_acp_jsonrpc__ha_cluster_status -->|allows| PCIRC_S9ClusterRoute
    PERM_external_acp_acp_jsonrpc__ha_meta -->|allows| PCIRC_S9ClusterRoute
    PERM_external_acp_acp_jsonrpc__ha_tasks_list -->|allows| PCIRC_S9ClusterRoute
    PERM_external_acp_acp_jsonrpc__initialize -->|allows| PCIRC_S9ClusterRoute
    PERM_external_acp_acp_jsonrpc__session_cancel -->|allows| PCIRC_S9ClusterRoute
    PERM_external_acp_acp_jsonrpc__session_load -->|allows| PCIRC_S9ClusterRoute
    PERM_external_acp_acp_jsonrpc__session_new -->|allows| PCIRC_S9ClusterRoute
    PERM_external_acp_acp_jsonrpc__session_permission_response -->|allows| PCIRC_S9ClusterRoute
    PERM_external_acp_acp_jsonrpc__session_prompt -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___ -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___acp -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___acp_events -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_agents__key__debug_context -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_agents__key__paths -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_agents__key__state -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_android_a11y_action -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_android_a11y_status -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_android_browser_op -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_android_browser_search -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_android_browser_status -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_android_device_security -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_android_sandbox_exec -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_android_sandbox_mirror -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_android_sandbox_reset -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_android_sandbox_status -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_android_sandbox_toggle -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_android_storage_policy -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_android_storage_cleanup -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_android_storage_list -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_android_storage_read -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_android_storage_usage -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_approvals_inbox -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_browser_frame -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_browser_input -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_browser_nodes -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_browser_op -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_browser_takeover_intent -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_bugs -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_chat -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_chat_history -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_chat_sessions_search -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_checkpoints_backfill_three_t -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_cluster_envelope -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_cluster_provider_error -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_daemon_releases_artifacts -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_daemon_releases_artifacts__o -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_daemon_releases_download__os -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_daemon_releases_ui_bundle -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_daemon_update_notify -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_daemon_update_pull -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_daemon_update_stage -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_daemon_update_status -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_daemon_upgrade -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_designs__design_id__document -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_events -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_health -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_liveness -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_mcp_event_subscriptions -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_mcp_event_subscriptions__id_ -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_mcp_event_subscriptions__id_ -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_mcp_event_subscriptions__id_ -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_mcp_external_candidates -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_mcp_import -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_mcp_servers -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_mcp_servers__name_ -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_mcp_servers__name__events -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_mcp_servers__name__probe -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_mcp_webhooks__subscription_i -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_memory_pending -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_meta -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_nodes -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_nodes_metrics -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_nodes_upgrade_all -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_nodes__node_id__proxy___rest -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_nodes__node_id__upgrade -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_op__resource___id_ -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_patrol_events -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_patrol__project_id__receive -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_projects__project_id__swarm_ -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_providers -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_providers_health -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_qqbot_inbound -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_query__resource___view_ -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_runtime_status -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_safety_guard -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_skills -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_state_snapshot -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_stats_usage -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_system_metrics -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_system_ui_schema -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_tasks -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_tasks__id_ -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_tasks__id__journal -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_tasks__id__kernel_tool -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_tasks__id__steer -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_vscreen_act -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_vscreen_create -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_vscreen_destroy -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_vscreen_launch -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_vscreen_observe -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_vscreen_status -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_workspaces -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_zterm_exec -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_zterm_login -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_zterm_logout -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_zterm_machines -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_zterm_peer_exec -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___api_zterm_status -->|allows| PCIRC_S9ClusterRoute
    PERM_http_client_http_gateway___updates__file_ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__agent__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__approval_inbox__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__bug__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__chat_queue__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__cluster__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__config__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__connection_route__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__daemon__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__design__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__fs__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__hot_override__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__mcp__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__memory__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__memory_conflict__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__node__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__patrol__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__plugin__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__project__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__provider__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__qqbot__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__runtime__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__stats__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__storage__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__system__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__task__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__ticket__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__upgrade__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__vault__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__workspace__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_api__zterm__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_query__agent__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_query__bedrock__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_query__chat__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_query__checkpoint__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_query__cluster__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_query__connection_route__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_query__daemon__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_query__design__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_query__fs__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_query__hot_override__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_query__memory__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_query__patrol__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_query__plugin__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_query__project__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_query__provider__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_query__qqbot__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_query__runtime__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_query__storage__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_query__task__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_query__tech_master_evolution__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_query__upgrade__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_query__vault__ -->|allows| PCIRC_S9ClusterRoute
    PERM_human_http_query__zterm__ -->|allows| PCIRC_S9ClusterRoute
    PCIRC_UiV2CeoPulseCkptCircuit["UiV2CeoPulseCkptCircuit (Pure)"]
    PERM_Ceo____deny -->|allows| PCIRC_UiV2CeoPulseCkptCircuit
    PCIRC_UiV2McpPickerChip["UiV2McpPickerChip (Pure)"]
    PERM____deny -->|allows| PCIRC_UiV2McpPickerChip
    PCIRC_UiV2TaskActionStripChip["UiV2TaskActionStripChip (Pure)"]
    PERM_any_kernel_tool__task__ -->|allows| PCIRC_UiV2TaskActionStripChip
    PERM_external_acp_acp_jsonrpc__ha_tasks_list -->|allows| PCIRC_UiV2TaskActionStripChip
    PERM_http_client_http_gateway___api_tasks -->|allows| PCIRC_UiV2TaskActionStripChip
    PERM_http_client_http_gateway___api_tasks__id_ -->|allows| PCIRC_UiV2TaskActionStripChip
    PERM_http_client_http_gateway___api_tasks__id__journal -->|allows| PCIRC_UiV2TaskActionStripChip
    PERM_http_client_http_gateway___api_tasks__id__kernel_tool -->|allows| PCIRC_UiV2TaskActionStripChip
    PERM_http_client_http_gateway___api_tasks__id__steer -->|allows| PCIRC_UiV2TaskActionStripChip
    PERM_human_http_api__task__ -->|allows| PCIRC_UiV2TaskActionStripChip
    PERM_human_http_query__task__ -->|allows| PCIRC_UiV2TaskActionStripChip
    PCIRC_UiV2ToolTraceFoldChip["UiV2ToolTraceFoldChip (Pure)"]
    PERM____deny -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__android__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__approval__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__ask__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__board__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__browser__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__bug__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__charter__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__checkpoint__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__cluster__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__code__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__comm__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__cua__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__desktop__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__edge__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__escalate__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__evo__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__exec__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__file__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__fs__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__gov__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__image__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__inbox__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__ledger__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__mcp__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__media__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__memory__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__mobile__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__node__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__patrol__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__permission__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__plan__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__plugin__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__policy__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__qqbot__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__remote__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__review__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__schedule__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__scope__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__session__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__swarm__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__task__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__tech_master__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__ticket__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__timer__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__tool__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__turn__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__upgrade__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__user__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__vault__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__vdag__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__vscreen__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
    PERM_any_kernel_tool__workspace__ -->|allows| PCIRC_UiV2ToolTraceFoldChip
```
