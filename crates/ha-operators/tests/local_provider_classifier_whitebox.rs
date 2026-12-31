use ha_operators::cache_slot_op::{
    is_local_deployed_provider, resolve_effective_provider_max_inflight,
};

#[test]
fn mixed_catalog_cloud_proxy_is_not_misclassified_as_local_provider() {
    let mixed_models = vec![
        "deepseek-v4.1-flash-1214".to_string(),
        "gpt-6.2-sol".to_string(),
        "mlx-community/Ideogram-4.6-dev-8bit".to_string(),
        "local-image.ideogram-4.6-dev-mlx-8bit".to_string(),
    ];

    let is_local_rcc = is_local_deployed_provider(
        "rcc-responses",
        "http://127.0.0.1:4444",
        "RCC Responses",
        "auto",
        &mixed_models,
    );
    assert!(
        !is_local_rcc,
        "mixed-catalog cloud proxy rcc-responses must not be classified as local-deployed"
    );
    assert_eq!(
        resolve_effective_provider_max_inflight(None, is_local_rcc, 0),
        0,
        "mixed-catalog cloud proxy must remain uncapped (maxInFlight=0) by default"
    );

    let is_local_public = is_local_deployed_provider(
        "openrouter",
        "https://openrouter.ai/api/v1",
        "OpenRouter",
        "auto",
        &["mlx-community/Ideogram-4.6-dev-8bit".to_string()],
    );
    assert!(
        !is_local_public,
        "public HTTPS endpoint with local marker in catalog must not be classified as local"
    );

    let is_local_pure_catalog = is_local_deployed_provider(
        "my-mac",
        "http://192.168.1.50:9090",
        "My Mac",
        "auto",
        &[
            "omlx/Qwen4-35B".to_string(),
            "mlx-community/Qwen3-32B".to_string(),
        ],
    );
    assert!(
        is_local_pure_catalog,
        "private-host provider whose concrete catalog is exclusively local must remain local"
    );
    assert_eq!(
        resolve_effective_provider_max_inflight(None, is_local_pure_catalog, 0),
        4
    );

    let is_local_rcc_10000 = is_local_deployed_provider(
        "rcc-10000",
        "http://100.66.1.82:10000",
        "RCC 10000 (oMLX Qwen4 35B)",
        "omlx/Qwen4-35B-A3B-oQ8e-mtp",
        &[],
    );
    assert!(is_local_rcc_10000);
    assert_eq!(
        resolve_effective_provider_max_inflight(None, is_local_rcc_10000, 0),
        4
    );

    let is_local_ollama = is_local_deployed_provider(
        "local-ollama",
        "http://127.0.0.1:11434",
        "Ollama",
        "qwen3:32b",
        &[],
    );
    assert!(is_local_ollama);
    assert_eq!(
        resolve_effective_provider_max_inflight(None, is_local_ollama, 0),
        4
    );

    let is_local_concrete_remote = is_local_deployed_provider(
        "rcc-responses",
        "http://127.0.0.1:4444",
        "RCC Responses",
        "gpt-6.2-sol",
        &["mlx-community/Ideogram-4.6-dev-8bit".to_string()],
    );
    assert!(
        !is_local_concrete_remote,
        "concrete non-local model on mixed proxy must not be classified as local"
    );
}
