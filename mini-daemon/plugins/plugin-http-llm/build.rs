fn main() {
    let cfg = mini_config::gate_scanner::GateConfig::standard("plugin-http-llm")
        .with_g15_ratchet(&[
            ("anthropic_cache.rs::attach_cache_control_to_message", 1),
            ("anthropic_cache.rs::block_has_cacheable_content", 1),
            ("anthropic_cache.rs::msg_has_cacheable_content", 1),
            ("client.rs::invoke_remote_llm_inner", 1),
            ("client_helpers.rs::convert_messages_to_responses_input", 1),
            ("client_helpers.rs::is_local_or_private_url", 1),
            ("main.rs::handle_method", 1),
            ("sse_parser.rs::process_anthropic_event", 1),
            ("sse_parser.rs::process_responses_event", 2),
            ("wire_tools.rs::convert_messages_to_anthropic", 1),
            ("wire_tools.rs::convert_messages_to_chat_completions", 1),
        ]);
    mini_config::gate_scanner::enforce_crate_gate(&cfg);
}
