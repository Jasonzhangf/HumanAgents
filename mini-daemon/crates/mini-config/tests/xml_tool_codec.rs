use mini_config::{
    build_known_tool_wire_map_from_manifest, extract_xml_tool_calls_from_text,
    sanitize_user_visible_text, split_safe_stream_prefix,
};

#[test]
fn extracts_real_live_user_reply_xml_tag_leak() {
    let raw = "<user__reply text=\"重启本身不是问题，问题在于下一步仍要我继续调试、打包或运行。\n\n1. 设备恢复连接后只读采集。\n2. 核实官方解锁渠道。\n\n要我把第 1 项现在就做吗？\"></user__reply>";
    let map = build_known_tool_wire_map_from_manifest();
    let ext = extract_xml_tool_calls_from_text(raw, &map);
    assert_eq!(ext.cleaned_text, "");
    assert_eq!(ext.tool_calls.len(), 1);
    assert_eq!(ext.tool_calls[0]["name"], "user.reply");
    let text = ext.tool_calls[0]["arguments"]["text"].as_str().unwrap_or("");
    assert!(text.contains("重启本身不是问题"));
    assert!(text.contains("1. 设备恢复连接后只读采集。"));

    let safe = sanitize_user_visible_text(raw);
    assert!(!safe.contains("<user__reply"));
    assert!(safe.contains("重启本身不是问题"));
}

#[test]
fn extracts_turn_end_child_elements_and_strips_control_tags_from_user_view() {
    let raw = "已完成排查。\n\n<turn__end>\n<outcome>succeeded</outcome>\n<result>根因已确认</result>\n</turn__end>";
    let map = build_known_tool_wire_map_from_manifest();
    let ext = extract_xml_tool_calls_from_text(raw, &map);
    assert_eq!(ext.cleaned_text, "已完成排查。");
    assert_eq!(ext.tool_calls.len(), 1);
    assert_eq!(ext.tool_calls[0]["name"], "turn.end");
    assert_eq!(ext.tool_calls[0]["arguments"]["status"], "succeeded");
    assert_eq!(ext.tool_calls[0]["arguments"]["summary"], "根因已确认");

    let safe = sanitize_user_visible_text(raw);
    assert_eq!(safe, "已完成排查。");
}

#[test]
fn extracts_self_closing_invoke_tool_call_and_goal_update() {
    let map = build_known_tool_wire_map_from_manifest();
    let raw = concat!(
        "<goal_update title=\"离线同步重构\">实现完整离线同步并补充单测</goal_update>\n",
        "<user__reply text=\"开始处理 &amp; 跟进\" />\n",
        "<tool_call>{\"name\":\"swarm__op\",\"arguments\":{\"op\":\"list\"}}</tool_call>\n",
        "<invoke name=\"user__present\"><parameter name=\"text\">报告正文</parameter></invoke>"
    );
    let ext = extract_xml_tool_calls_from_text(raw, &map);
    assert_eq!(ext.cleaned_text, "");
    assert_eq!(ext.goal_updates.len(), 1);
    assert_eq!(ext.goal_updates[0].title, "离线同步重构");
    assert_eq!(ext.goal_updates[0].goal, "实现完整离线同步并补充单测");
    assert_eq!(ext.tool_calls.len(), 3);
    assert_eq!(ext.tool_calls[0]["name"], "user.reply");
    assert_eq!(ext.tool_calls[0]["arguments"]["text"], "开始处理 & 跟进");
    assert_eq!(ext.tool_calls[1]["name"], "swarm.op");
    assert_eq!(ext.tool_calls[2]["name"], "user.present");
    assert_eq!(ext.tool_calls[2]["arguments"]["text"], "报告正文");
}

#[test]
fn preserves_code_blocks_inline_code_and_unknown_tags() {
    let map = build_known_tool_wire_map_from_manifest();
    let raw = "说明：`Vec<String>` 和 `<user__reply text=\"x\"></user__reply>` 是示例。\n```xml\n<turn__end><status>ok</status></turn__end>\n```\n<div>保留</div>";
    let ext = extract_xml_tool_calls_from_text(raw, &map);
    assert!(ext.tool_calls.is_empty());
    assert!(ext.goal_updates.is_empty());
    assert_eq!(ext.cleaned_text, raw);
}

#[test]
fn split_safe_stream_prefix_holds_partial_tags_only() {
    let map = build_known_tool_wire_map_from_manifest();
    let mut pending = String::from("你好 <user");
    let s1 = split_safe_stream_prefix(&mut pending, &map, false);
    assert_eq!(s1, "你好 ");
    assert_eq!(pending, "<user");

    pending.push_str("__reply text=\"ok\"></user__reply> 完成");
    let s2 = split_safe_stream_prefix(&mut pending, &map, false);
    assert_eq!(s2, "完成");
    assert!(pending.is_empty());

    let mut plain = String::from("a < b 正常");
    let s3 = split_safe_stream_prefix(&mut plain, &map, false);
    assert_eq!(s3, "a < b 正常");
    assert!(plain.is_empty());
}
