fn test_temp_root() -> std::path::PathBuf {
    let shared = std::path::PathBuf::from("/Volumes/extension/tmp/humanagent");
    if shared.is_dir() {
        shared
    } else {
        std::env::temp_dir().join("humanagent")
    }
}

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::fsm::{TurnLoopState, TurnStepCounters};
use ha_operators::retry_op::RetryError;
use ha_operators::subjects::s5_turn_verification::{
    s5_stream_step_route, StreamStepRouteRequest, StreamStepStage,
    DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
};
use ha_runtime::plugins::{
    ExecutionBackend, ExecutionContextPrepArgs, ExecutionSessionClearScope,
    ExecutionStreamStepArgs, PluginFuture, PreparedExecutionRequest,
};
use ha_runtime::KernelRuntime;
use ha_types::{StreamStepRoute, TurnStepRef};
use pipeline_runtime::ontology::CompositeChip;
use std::ops::ControlFlow;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

struct MockThirdBackend {
    cleared: AtomicUsize,
    prepared: AtomicUsize,
}

impl ExecutionBackend for MockThirdBackend {
    fn id(&self) -> &'static str {
        "mock_third"
    }

    fn parse_endpoint_marker(&self, base_url: &str) -> Option<(String, Option<String>)> {
        let rest = base_url.strip_prefix("mock-third://")?;
        let (mode, query) = rest.split_once('?').unwrap_or((rest, ""));
        let effort = query
            .split('&')
            .find_map(|pair| pair.strip_prefix("effort="))
            .map(str::to_string);
        Some((mode.to_string(), effort))
    }

    fn clear_session(&self, _data_root: &Path, _scope: ExecutionSessionClearScope<'_>) {
        self.cleared.fetch_add(1, Ordering::SeqCst);
    }

    fn prepare_turn<'a>(
        &'a self,
        _rt: &'a KernelRuntime,
        _args: ExecutionContextPrepArgs<'a>,
    ) -> Result<PreparedExecutionRequest, RetryError> {
        self.prepared.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new("mock-prepared".to_string()))
    }

    fn stream_step<'a>(
        &'a self,
        _rt: &'a Arc<KernelRuntime>,
        _args: ExecutionStreamStepArgs<'a>,
    ) -> PluginFuture<'a, ControlFlow<(), RetryError>> {
        Box::pin(async { ControlFlow::Break(()) })
    }
}

#[tokio::test]
async fn third_mock_backend_resolves_and_routes_without_core_changes() {
    let dir = test_temp_root().join(format!(
        "exec-backend-mock-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let mock = Arc::new(MockThirdBackend {
        cleared: AtomicUsize::new(0),
        prepared: AtomicUsize::new(0),
    });
    rt.register_execution_backend(mock.clone());

    assert_eq!(rt.registered_cli_backend_ids(), vec!["mock_third"]);
    assert!(rt
        .resolve_execution_backend("https://api.example.com/v1")
        .is_none());

    let resolved = rt
        .resolve_execution_backend("mock-third://fast?effort=low")
        .expect("mock backend should resolve dynamically by endpoint marker");
    assert_eq!(resolved.id, "mock_third");
    assert_eq!(resolved.prompt_mode, "fast");
    assert_eq!(resolved.effort.as_deref(), Some("low"));

    // Default steer/abort/clear_session contract works out of the box.
    assert!(resolved.plugin.steer(&rt, "t-1", "hi").await.is_err());
    assert!(resolved.plugin.abort(&rt, "t-1").await.is_ok());
    rt.clear_all_cli_backend_sessions(ExecutionSessionClearScope::Task("t-1"));
    assert_eq!(mock.cleared.load(Ordering::SeqCst), 1);

    // Route table handles any external backend agnostically (prepare -> run -> failover reset).
    let active_counters = TurnStepCounters {
        phase: TurnLoopState::Preparing,
        ..Default::default()
    };
    let needs_prepare_route = s5_stream_step_route()
        .run(
            &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
            StreamStepRouteRequest {
                turn_step: TurnStepRef::new("t-mock", 0).unwrap(),
                counters: active_counters,
                stage: StreamStepStage::Entry {
                    has_external_backend: true,
                    backend_prepared: false,
                },
                aborted: false,
            },
        )
        .unwrap();
    assert_eq!(
        needs_prepare_route.route,
        StreamStepRoute::ExternalBackend {
            needs_prepare: true
        }
    );

    let ready_route = s5_stream_step_route()
        .run(
            &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
            StreamStepRouteRequest {
                turn_step: TurnStepRef::new("t-mock", 0).unwrap(),
                counters: active_counters,
                stage: StreamStepStage::Entry {
                    has_external_backend: true,
                    backend_prepared: true,
                },
                aborted: false,
            },
        )
        .unwrap();
    assert_eq!(
        ready_route.route,
        StreamStepRoute::ExternalBackend {
            needs_prepare: false
        }
    );

    let http_route = s5_stream_step_route()
        .run(
            &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
            StreamStepRouteRequest {
                turn_step: TurnStepRef::new("t-mock", 0).unwrap(),
                counters: active_counters,
                stage: StreamStepStage::Entry {
                    has_external_backend: false,
                    backend_prepared: false,
                },
                aborted: false,
            },
        )
        .unwrap();
    assert_eq!(http_route.route, StreamStepRoute::PrepareAndCompact);

    let failover_post = s5_stream_step_route()
        .run(
            &DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE,
            StreamStepRouteRequest {
                turn_step: TurnStepRef::new("t-mock", 0).unwrap(),
                counters: TurnStepCounters {
                    phase: TurnLoopState::FailingOver,
                    ..Default::default()
                },
                stage: StreamStepStage::PostStep {
                    step_ended: false,
                    has_tool_calls: false,
                    rotated_checkpoint: false,
                },
                aborted: false,
            },
        )
        .unwrap();
    assert_eq!(
        failover_post.route,
        StreamStepRoute::RetryBackoffOrRotate {
            reset_codec_session: true,
            reset_backend_request: true,
        }
    );

    std::fs::remove_dir_all(&dir).ok();
}
