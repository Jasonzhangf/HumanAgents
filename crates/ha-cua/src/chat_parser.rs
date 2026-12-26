//! Pure zero-I/O chat message and mention parser across desktop chat apps (WeChat, Slack, Feishu).

use crate::types::{AxNode, AxTreeResult, OcrResult, OcrTextBox, WindowBounds};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub sender: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<String>,
    pub is_self: bool,
    pub is_mention: bool,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<WindowBounds>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionMention {
    pub contact: String,
    pub preview: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<String>,
    pub has_mention_badge: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<WindowBounds>,
}

#[derive(Debug, Clone)]
struct OcrLine {
    text: String,
    bounds: WindowBounds,
}

#[derive(Debug, Clone)]
struct ParsedRow {
    order: usize,
    ax_text: String,
    bounds: Option<WindowBounds>,
}

fn non_empty_trimmed(opt: &Option<String>) -> Option<&str> {
    opt.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

fn node_primary_text(node: &AxNode) -> Option<String> {
    non_empty_trimmed(&node.value)
        .or_else(|| non_empty_trimmed(&node.title))
        .or_else(|| non_empty_trimmed(&node.description))
        .map(ToString::to_string)
}

fn header_text_of_node(node: &AxNode) -> Option<String> {
    non_empty_trimmed(&node.title)
        .or_else(|| non_empty_trimmed(&node.value))
        .or_else(|| non_empty_trimmed(&node.description))
        .map(ToString::to_string)
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn parse_hh_mm(s: &str) -> bool {
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() != 2 && parts.len() != 3 {
        return false;
    }
    if !(1..=2).contains(&parts[0].len()) || parts[1].len() != 2 {
        return false;
    }
    if parts.len() == 3 && parts[2].len() != 2 {
        return false;
    }
    if !is_digits(parts[0]) || !is_digits(parts[1]) {
        return false;
    }
    if parts.len() == 3 && !is_digits(parts[2]) {
        return false;
    }
    let hour: u32 = parts[0].parse().unwrap_or(99);
    let min: u32 = parts[1].parse().unwrap_or(99);
    let sec: u32 = if parts.len() == 3 {
        parts[2].parse().unwrap_or(99)
    } else {
        0
    };
    hour <= 23 && min <= 59 && sec <= 59
}

fn parse_slash_or_dash_date(s: &str) -> bool {
    let sep = if s.contains('/') {
        '/'
    } else if s.contains('-') {
        '-'
    } else {
        return false;
    };
    let parts: Vec<&str> = s.split(sep).collect();
    if parts.len() == 3 {
        if parts[0].len() != 4 || !is_digits(parts[0]) {
            return false;
        }
        let m: u32 = parts[1].parse().unwrap_or(0);
        let d: u32 = parts[2].parse().unwrap_or(0);
        return (1..=12).contains(&m) && (1..=31).contains(&d);
    }
    if parts.len() == 2 {
        if !is_digits(parts[0]) || !is_digits(parts[1]) {
            return false;
        }
        let m: u32 = parts[0].parse().unwrap_or(0);
        let d: u32 = parts[1].parse().unwrap_or(0);
        return (1..=12).contains(&m) && (1..=31).contains(&d);
    }
    false
}

fn parse_cjk_date(s: &str) -> bool {
    let rest = if let Some(idx) = s.find('年') {
        let y = &s[..idx];
        if y.len() != 4 || !is_digits(y) {
            return false;
        }
        &s[idx + '年'.len_utf8()..]
    } else {
        s
    };
    let Some(m_idx) = rest.find('月') else {
        return false;
    };
    let m_str = &rest[..m_idx];
    let after_m = &rest[m_idx + '月'.len_utf8()..];
    let Some(d_str) = after_m.strip_suffix('日') else {
        return false;
    };
    if !is_digits(m_str) || !is_digits(d_str) {
        return false;
    }
    let m: u32 = m_str.parse().unwrap_or(0);
    let d: u32 = d_str.parse().unwrap_or(0);
    (1..=12).contains(&m) && (1..=31).contains(&d)
}

fn is_day_keyword(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "yesterday"
            | "today"
            | "monday"
            | "tuesday"
            | "wednesday"
            | "thursday"
            | "friday"
            | "saturday"
            | "sunday"
            | "mon"
            | "tue"
            | "wed"
            | "thu"
            | "fri"
            | "sat"
            | "sun"
    ) || matches!(
        token,
        "昨天"
            | "前天"
            | "今天"
            | "星期一"
            | "星期二"
            | "星期三"
            | "星期四"
            | "星期五"
            | "星期六"
            | "星期日"
            | "星期天"
            | "周一"
            | "周二"
            | "周三"
            | "周四"
            | "周五"
            | "周六"
            | "周日"
            | "周天"
    )
}

fn is_meridiem(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    matches!(lower.as_str(), "am" | "pm" | "a.m." | "p.m.")
        || matches!(token, "上午" | "下午" | "晚上" | "凌晨" | "中午" | "早上")
}

/// Returns `true` when `raw` is a standalone chat timestamp divider row (e.g. `09:41`, `昨天 18:30`, `Yesterday`, `2026/12/26`).
pub fn is_timestamp_divider(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 40 {
        return false;
    }
    let normalized = trimmed.replace(',', " ");
    let tokens: Vec<&str> = normalized.split_whitespace().collect();
    if tokens.is_empty() || tokens.len() > 4 {
        return false;
    }

    let mut has_core = false;
    let mut has_date_or_day = false;
    let mut has_time = false;
    for tok in tokens {
        if parse_hh_mm(tok) {
            if has_time {
                return false;
            }
            has_time = true;
            has_core = true;
        } else if parse_slash_or_dash_date(tok) || parse_cjk_date(tok) || is_day_keyword(tok) {
            if has_date_or_day {
                return false;
            }
            has_date_or_day = true;
            has_core = true;
        } else if is_meridiem(tok) {
            continue;
        } else {
            return false;
        }
    }
    has_core
}

fn is_generic_placeholder(raw: &str) -> bool {
    let t = raw.trim();
    if t.is_empty() {
        return true;
    }
    let lower = t.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "message"
            | "chat message"
            | "item"
            | "row"
            | "cell"
            | "axrow"
            | "axcell"
            | "axstatictext"
            | "[message]"
            | "[image]"
            | "[picture]"
            | "[photo]"
            | "[sticker]"
            | "[emoji]"
            | "[voice]"
            | "[audio]"
            | "[video]"
            | "[file]"
            | "[card]"
            | "text"
            | "content"
            | "unknown"
    ) || matches!(
        t,
        "[消息]"
            | "[图片]"
            | "[表情]"
            | "[动画表情]"
            | "[语音]"
            | "[视频]"
            | "[文件]"
            | "[链接]"
            | "[卡片]"
            | "消息"
    )
}

fn build_children_map(nodes: &[AxNode]) -> HashMap<&str, Vec<&AxNode>> {
    let mut map: HashMap<&str, Vec<&AxNode>> = HashMap::new();
    for node in nodes {
        if let Some(pid) = node.parent_id.as_deref() {
            map.entry(pid).or_default().push(node);
        }
    }
    map
}

fn collect_descendants<'a>(
    root_id: &str,
    children_map: &HashMap<&'a str, Vec<&'a AxNode>>,
) -> Vec<&'a AxNode> {
    let mut out = Vec::new();
    let mut stack: Vec<&str> = vec![root_id];
    let mut visited: HashSet<&str> = HashSet::new();
    visited.insert(root_id);
    while let Some(cur) = stack.pop() {
        if let Some(children) = children_map.get(cur) {
            for child in children {
                if visited.insert(child.element_id.as_str()) {
                    out.push(*child);
                    stack.push(child.element_id.as_str());
                }
            }
        }
    }
    out
}

fn direct_rows<'a>(
    list_node: &'a AxNode,
    nodes: &'a [AxNode],
    children_map: &HashMap<&'a str, Vec<&'a AxNode>>,
) -> Vec<&'a AxNode> {
    if let Some(children) = children_map.get(list_node.element_id.as_str()) {
        if !children.is_empty() {
            return children.clone();
        }
    }
    // Fallback when `parent_id` links are omitted: pick nodes right after the list at depth + 1.
    let list_pos = nodes
        .iter()
        .position(|n| n.element_id == list_node.element_id)
        .unwrap_or(nodes.len());
    let mut rows = Vec::new();
    for n in nodes.iter().skip(list_pos + 1) {
        if n.depth <= list_node.depth {
            break;
        }
        if n.depth == list_node.depth + 1 {
            rows.push(n);
        }
    }
    rows
}

fn union_bounds(nodes: &[&AxNode], own: Option<WindowBounds>) -> Option<WindowBounds> {
    if let Some(b) = own.filter(WindowBounds::is_valid) {
        return Some(b);
    }
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for n in nodes {
        if let Some(b) = n.bounds.filter(WindowBounds::is_valid) {
            min_x = min_x.min(b.x);
            min_y = min_y.min(b.y);
            max_x = max_x.max(b.x + b.width);
            max_y = max_y.max(b.y + b.height);
        }
    }
    if min_x.is_finite() && max_x > min_x && max_y > min_y {
        Some(WindowBounds {
            x: min_x,
            y: min_y,
            width: max_x - min_x,
            height: max_y - min_y,
        })
    } else {
        None
    }
}

fn find_message_list<'a>(ax: &'a AxTreeResult, list_identifier: Option<&str>) -> Option<&'a AxNode> {
    if let Some(id) = list_identifier {
        if let Some(n) = ax
            .nodes
            .iter()
            .find(|n| n.role == "AXList" && n.identifier.as_deref() == Some(id))
        {
            return Some(n);
        }
        return ax
            .nodes
            .iter()
            .find(|n| n.identifier.as_deref() == Some(id));
    }
    if let Some(n) = ax
        .nodes
        .iter()
        .find(|n| n.role == "AXList" && n.identifier.as_deref() == Some("chat_message_list"))
    {
        return Some(n);
    }
    ax.nodes
        .iter()
        .filter(|n| n.role == "AXList")
        .max_by(|a, b| {
            let ar = a.bounds.map(|bb| bb.x + bb.width).unwrap_or(0.0);
            let br = b.bounds.map(|bb| bb.x + bb.width).unwrap_or(0.0);
            let aw = a.bounds.map(|bb| bb.width).unwrap_or(0.0);
            let bw = b.bounds.map(|bb| bb.width).unwrap_or(0.0);
            ar.total_cmp(&br).then_with(|| aw.total_cmp(&bw))
        })
}

fn find_session_list<'a>(ax: &'a AxTreeResult, list_identifier: Option<&str>) -> Option<&'a AxNode> {
    if let Some(id) = list_identifier {
        if let Some(n) = ax
            .nodes
            .iter()
            .find(|n| n.role == "AXList" && n.identifier.as_deref() == Some(id))
        {
            return Some(n);
        }
        return ax
            .nodes
            .iter()
            .find(|n| n.identifier.as_deref() == Some(id));
    }
    if let Some(n) = ax
        .nodes
        .iter()
        .find(|n| n.role == "AXList" && n.identifier.as_deref() == Some("session_list"))
    {
        return Some(n);
    }
    ax.nodes
        .iter()
        .filter(|n| n.role == "AXList")
        .min_by(|a, b| {
            let ax_x = a.bounds.map(|bb| bb.x).unwrap_or(f64::MAX);
            let bx_x = b.bounds.map(|bb| bb.x).unwrap_or(f64::MAX);
            ax_x.total_cmp(&bx_x)
        })
}

fn infer_ocr_window_bounds(ax: &AxTreeResult, ocr: &OcrResult, list_bounds: Option<WindowBounds>) -> WindowBounds {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for n in &ax.nodes {
        if let Some(b) = n.bounds.filter(WindowBounds::is_valid) {
            min_x = min_x.min(b.x);
            min_y = min_y.min(b.y);
            max_x = max_x.max(b.x + b.width);
            max_y = max_y.max(b.y + b.height);
        }
    }
    if let Some(b) = list_bounds.filter(WindowBounds::is_valid) {
        min_x = min_x.min(b.x);
        min_y = min_y.min(b.y);
        max_x = max_x.max(b.x + b.width);
        max_y = max_y.max(b.y + b.height);
    }
    for bx in &ocr.boxes {
        if bx.bounds.is_valid() {
            min_x = min_x.min(bx.bounds.x);
            min_y = min_y.min(bx.bounds.y);
            max_x = max_x.max(bx.bounds.x + bx.bounds.width);
            max_y = max_y.max(bx.bounds.y + bx.bounds.height);
        }
    }
    if min_x.is_finite() && max_x > min_x && max_y > min_y {
        WindowBounds {
            x: min_x,
            y: min_y,
            width: max_x - min_x,
            height: max_y - min_y,
        }
    } else {
        WindowBounds {
            x: 0.0,
            y: 0.0,
            width: (ocr.image_width.max(1)) as f64,
            height: (ocr.image_height.max(1)) as f64,
        }
    }
}

/// Extracts active chat header from AX (`preferred_identifier`, `current_chat_name_label`,
/// `chat_input_field.title`) with optional Vision OCR top-header fallback.
pub fn extract_active_chat_header(
    ax: &AxTreeResult,
    ocr: Option<&OcrResult>,
    preferred_identifier: Option<&str>,
    list_bounds: Option<WindowBounds>,
) -> Option<String> {
    if let Some(id) = preferred_identifier {
        for n in &ax.nodes {
            if n.identifier.as_deref() == Some(id) {
                if let Some(text) = header_text_of_node(n) {
                    return Some(text);
                }
            }
        }
    } else {
        for n in &ax.nodes {
            if n.identifier.as_deref() == Some("current_chat_name_label") {
                if let Some(text) = header_text_of_node(n) {
                    return Some(text);
                }
            }
        }
        for n in &ax.nodes {
            if n.identifier.as_deref() == Some("chat_input_field") {
                if let Some(text) = non_empty_trimmed(&n.title) {
                    return Some(text.to_string());
                }
            }
        }
    }

    let ocr_res = ocr?;
    let win = infer_ocr_window_bounds(ax, ocr_res, list_bounds);
    let pane_left = list_bounds
        .filter(WindowBounds::is_valid)
        .map(|b| b.x)
        .unwrap_or(win.x);
    let header_bottom = list_bounds
        .filter(WindowBounds::is_valid)
        .map(|b| b.y)
        .unwrap_or(win.y + win.height * 0.12);

    let mut header_boxes: Vec<&OcrTextBox> = ocr_res
        .boxes
        .iter()
        .filter(|bx| {
            let t = bx.text.trim();
            if t.is_empty() || is_timestamp_divider(t) || !bx.bounds.is_valid() {
                return false;
            }
            let cx = bx.bounds.x + bx.bounds.width * 0.5;
            let cy = bx.bounds.y + bx.bounds.height * 0.5;
            cx >= pane_left - 4.0 && cy <= header_bottom + 2.0
        })
        .collect();
    header_boxes.sort_by(|a, b| {
        a.bounds
            .y
            .total_cmp(&b.bounds.y)
            .then_with(|| a.bounds.x.total_cmp(&b.bounds.x))
    });
    header_boxes.first().map(|bx| bx.text.trim().to_string())
}

fn split_sender_prefix(text: &str) -> Option<(String, String)> {
    let colon_pos = text.find('：').map(|i| (i, '：'.len_utf8())).or_else(|| {
        text.find(':').map(|i| (i, ':'.len_utf8()))
    })?;
    let (idx, sep_len) = colon_pos;
    let sender = text[..idx].trim();
    let content = text[idx + sep_len..].trim();
    if sender.is_empty() || content.is_empty() {
        return None;
    }
    let sender_chars = sender.chars().count();
    if sender_chars > 24 || sender.starts_with('@') {
        return None;
    }
    let lower_sender = sender.to_ascii_lowercase();
    if matches!(lower_sender.as_str(), "http" | "https" | "ftp" | "file") {
        return None;
    }
    if is_digits(sender) || is_timestamp_divider(text) {
        return None;
    }
    Some((sender.to_string(), content.to_string()))
}

fn needs_space_between(prev: &str, next: &str) -> bool {
    let Some(a) = prev.chars().last() else {
        return false;
    };
    let Some(b) = next.chars().next() else {
        return false;
    };
    !(a.is_whitespace() || b.is_whitespace())
}

fn group_boxes_into_lines(mut boxes: Vec<&OcrTextBox>) -> Vec<OcrLine> {
    if boxes.is_empty() {
        return Vec::new();
    }
    boxes.sort_by(|a, b| {
        let acy = a.bounds.y + a.bounds.height * 0.5;
        let bcy = b.bounds.y + b.bounds.height * 0.5;
        acy.total_cmp(&bcy)
            .then_with(|| a.bounds.x.total_cmp(&b.bounds.x))
    });

    let mut groups: Vec<Vec<&OcrTextBox>> = Vec::new();
    for bx in boxes {
        let cy = bx.bounds.y + bx.bounds.height * 0.5;
        let placed = if let Some(last_group) = groups.last_mut() {
            let ref_box = last_group[0];
            let ref_cy = ref_box.bounds.y + ref_box.bounds.height * 0.5;
            let tol = (ref_box.bounds.height.min(bx.bounds.height) * 0.6).max(6.0);
            if (cy - ref_cy).abs() <= tol {
                last_group.push(bx);
                true
            } else {
                false
            }
        } else {
            false
        };
        if !placed {
            groups.push(vec![bx]);
        }
    }

    let mut lines = Vec::with_capacity(groups.len());
    for mut g in groups {
        g.sort_by(|a, b| a.bounds.x.total_cmp(&b.bounds.x));
        let mut text = String::new();
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for bx in g {
            let t = bx.text.trim();
            if t.is_empty() {
                continue;
            }
            if !text.is_empty() && needs_space_between(&text, t) {
                text.push(' ');
            }
            text.push_str(t);
            min_x = min_x.min(bx.bounds.x);
            min_y = min_y.min(bx.bounds.y);
            max_x = max_x.max(bx.bounds.x + bx.bounds.width);
            max_y = max_y.max(bx.bounds.y + bx.bounds.height);
        }
        if !text.is_empty() && min_x.is_finite() {
            lines.push(OcrLine {
                text,
                bounds: WindowBounds {
                    x: min_x,
                    y: min_y,
                    width: (max_x - min_x).max(1.0),
                    height: (max_y - min_y).max(1.0),
                },
            });
        }
    }
    lines
}

fn looks_like_sender_header(line: &OcrLine, pane_left: f64, pane_width: f64) -> bool {
    let t = line.text.trim();
    if t.is_empty() || t.chars().count() > 24 {
        return false;
    }
    if t.starts_with('@') || is_timestamp_divider(t) || is_generic_placeholder(t) {
        return false;
    }
    if t.ends_with('。') || t.ends_with('!') || t.ends_with('！') || t.ends_with('?') || t.ends_with('？') {
        return false;
    }
    let pane_mid = pane_left + pane_width * 0.5;
    let cx = line.bounds.x + line.bounds.width * 0.5;
    cx < pane_mid
}

fn row_lines_are_right_aligned(lines: &[OcrLine], pane_left: f64, pane_width: f64) -> bool {
    if lines.is_empty() || pane_width <= 1.0 {
        return false;
    }
    let pane_right = pane_left + pane_width;
    let mut min_x = f64::INFINITY;
    let mut max_right = f64::NEG_INFINITY;
    for l in lines {
        min_x = min_x.min(l.bounds.x);
        max_right = max_right.max(l.bounds.x + l.bounds.width);
    }
    let left_margin = (min_x - pane_left).max(0.0);
    let right_margin = (pane_right - max_right).max(0.0);
    let group_center = (min_x + max_right) * 0.5;
    group_center > pane_left + pane_width * 0.52 && right_margin + 12.0 < left_margin
}

fn check_content_mention(content: &str, mention_tokens: &[String], self_names: &[String]) -> bool {
    if content.is_empty() {
        return false;
    }
    let lower = content.to_lowercase();
    if lower.contains("@所有人") || lower.contains("@all") {
        return true;
    }
    for tok in mention_tokens {
        let t = tok.trim();
        if !t.is_empty() && lower.contains(&t.to_lowercase()) {
            return true;
        }
    }
    for name in self_names {
        let n = name.trim();
        if !n.is_empty() {
            let pattern = format!("@{}", n.to_lowercase());
            if lower.contains(&pattern) {
                return true;
            }
        }
    }
    false
}

fn is_self_name(sender: &str, self_names: &[String]) -> bool {
    let s = sender.trim();
    if s.is_empty() {
        return false;
    }
    let lower = s.to_lowercase();
    self_names.iter().any(|n| {
        let nt = n.trim();
        !nt.is_empty() && nt.to_lowercase() == lower
    })
}

fn extract_row_ax_text(row: &AxNode, children_map: &HashMap<&str, Vec<&AxNode>>) -> (String, Option<WindowBounds>) {
    let mut parts = Vec::new();
    let desc = collect_descendants(&row.element_id, children_map);
    if let Some(own) = node_primary_text(row) {
        parts.push(own);
    }
    if parts.is_empty() || parts.iter().all(|p| is_generic_placeholder(p)) {
        let mut static_nodes: Vec<&AxNode> = desc
            .iter()
            .copied()
            .filter(|n| {
                n.role == "AXStaticText" || n.role == "AXTextArea" || n.role == "AXTextField"
            })
            .collect();
        static_nodes.sort_by(|a, b| {
            let ay = a.bounds.map(|bb| bb.y).unwrap_or(0.0);
            let by = b.bounds.map(|bb| bb.y).unwrap_or(0.0);
            let ax = a.bounds.map(|bb| bb.x).unwrap_or(0.0);
            let bx = b.bounds.map(|bb| bb.x).unwrap_or(0.0);
            ay.total_cmp(&by).then_with(|| ax.total_cmp(&bx))
        });
        let mut collected = Vec::new();
        for sn in static_nodes {
            if let Some(t) = node_primary_text(sn) {
                if !is_generic_placeholder(&t) {
                    collected.push(t);
                }
            }
        }
        if !collected.is_empty() {
            parts = collected;
        }
    }
    let bounds = union_bounds(&desc, row.bounds);
    (parts.join("\n").trim().to_string(), bounds)
}

fn compute_row_bands(rows: &[ParsedRow]) -> Vec<Option<(f64, f64)>> {
    let mut bands = vec![None; rows.len()];
    for (i, row) in rows.iter().enumerate() {
        let Some(b) = row.bounds.filter(WindowBounds::is_valid) else {
            continue;
        };
        let mut top = b.y - 2.0;
        let mut bot = b.y + b.height + 2.0;
        if i > 0 {
            if let Some(pb) = rows[i - 1].bounds.filter(WindowBounds::is_valid) {
                let prev_bot = pb.y + pb.height;
                if prev_bot > top {
                    let mid = (prev_bot + b.y) * 0.5;
                    top = mid;
                }
            }
        }
        if i + 1 < rows.len() {
            if let Some(nb) = rows[i + 1].bounds.filter(WindowBounds::is_valid) {
                if nb.y < bot {
                    let mid = (b.y + b.height + nb.y) * 0.5;
                    bot = mid;
                }
            }
        }
        bands[i] = Some((top, bot));
    }
    bands
}

fn analyze_ocr_lines(
    lines: &[OcrLine],
    pane_left: f64,
    pane_width: f64,
) -> (Option<String>, String, Option<String>, bool) {
    let mut found_time: Option<String> = None;
    let mut non_time: Vec<&OcrLine> = Vec::new();
    for line in lines {
        if is_timestamp_divider(&line.text) {
            found_time = Some(line.text.trim().to_string());
        } else {
            non_time.push(line);
        }
    }
    if non_time.is_empty() {
        return (None, String::new(), found_time, false);
    }

    let owned_non_time: Vec<OcrLine> = non_time.iter().map(|l| (*l).clone()).collect();
    let right_aligned = row_lines_are_right_aligned(&owned_non_time, pane_left, pane_width);

    let mut sender: Option<String> = None;
    let mut body_start = 0usize;
    if !right_aligned && non_time.len() >= 2 && looks_like_sender_header(non_time[0], pane_left, pane_width) {
        sender = Some(non_time[0].text.trim().to_string());
        body_start = 1;
    }

    let mut body_parts = Vec::new();
    for line in &non_time[body_start..] {
        let t = line.text.trim();
        if !t.is_empty() {
            body_parts.push(t);
        }
    }
    let mut content = body_parts.join("\n");
    if sender.is_none() {
        if let Some((pfx_sender, pfx_content)) = split_sender_prefix(&content) {
            sender = Some(pfx_sender);
            content = pfx_content;
        }
    }
    (sender, content, found_time, right_aligned)
}

fn fallback_messages_from_ocr(
    ocr: &OcrResult,
    pane_bounds: WindowBounds,
    mention_tokens: &[String],
    self_names: &[String],
) -> Vec<ChatMessage> {
    let boxes: Vec<&OcrTextBox> = ocr
        .boxes
        .iter()
        .filter(|bx| {
            if bx.text.trim().is_empty() || !bx.bounds.is_valid() {
                return false;
            }
            let cx = bx.bounds.x + bx.bounds.width * 0.5;
            let cy = bx.bounds.y + bx.bounds.height * 0.5;
            cx >= pane_bounds.x - 4.0
                && cx <= pane_bounds.x + pane_bounds.width + 4.0
                && cy >= pane_bounds.y - 2.0
                && cy <= pane_bounds.y + pane_bounds.height + 2.0
        })
        .collect();
    let lines = group_boxes_into_lines(boxes);
    if lines.is_empty() {
        return Vec::new();
    }

    // Group consecutive lines into message blocks by vertical gap.
    let mut blocks: Vec<Vec<OcrLine>> = Vec::new();
    for line in lines {
        if is_timestamp_divider(&line.text) {
            blocks.push(vec![line]);
            continue;
        }
        let merge = if let Some(last_block) = blocks.last() {
            if last_block.len() == 1 && is_timestamp_divider(&last_block[0].text) {
                false
            } else if let Some(prev) = last_block.last() {
                let gap = line.bounds.y - (prev.bounds.y + prev.bounds.height);
                let align_same = (line.bounds.x - prev.bounds.x).abs() < pane_bounds.width * 0.25;
                gap <= prev.bounds.height.max(12.0) * 1.1 && align_same
            } else {
                false
            }
        } else {
            false
        };
        if merge {
            if let Some(last_block) = blocks.last_mut() {
                last_block.push(line);
            }
        } else {
            blocks.push(vec![line]);
        }
    }

    let mut current_time: Option<String> = None;
    let mut out = Vec::new();
    for block in blocks {
        let (ocr_sender, ocr_content, ocr_time, ocr_right) =
            analyze_ocr_lines(&block, pane_bounds.x, pane_bounds.width);
        if let Some(t) = ocr_time {
            current_time = Some(t);
        }
        if ocr_content.is_empty() {
            continue;
        }
        let mut is_self = ocr_right;
        let sender = match ocr_sender {
            Some(s) => {
                if is_self_name(&s, self_names) {
                    is_self = true;
                }
                s
            }
            None if is_self => self_names
                .first()
                .cloned()
                .unwrap_or_else(|| "self".to_string()),
            None => String::new(),
        };
        let is_mention = check_content_mention(&ocr_content, mention_tokens, self_names);
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for l in &block {
            min_x = min_x.min(l.bounds.x);
            min_y = min_y.min(l.bounds.y);
            max_x = max_x.max(l.bounds.x + l.bounds.width);
            max_y = max_y.max(l.bounds.y + l.bounds.height);
        }
        let bounds = if min_x.is_finite() {
            Some(WindowBounds {
                x: min_x,
                y: min_y,
                width: (max_x - min_x).max(1.0),
                height: (max_y - min_y).max(1.0),
            })
        } else {
            None
        };
        out.push(ChatMessage {
            sender,
            content: ocr_content,
            time: current_time.clone(),
            is_self,
            is_mention,
            source: "ocr".to_string(),
            bounds,
        });
    }
    out
}

/// Parses active chat header and structured messages from an `AxTreeResult` and optional `OcrResult`.
pub fn parse_chat_messages(
    ax: &AxTreeResult,
    ocr: Option<&OcrResult>,
    list_identifier: Option<&str>,
    mention_tokens: &[String],
    self_names: &[String],
) -> (Option<String>, Vec<ChatMessage>) {
    let children_map = build_children_map(&ax.nodes);
    let list_node = find_message_list(ax, list_identifier);
    let list_bounds = list_node.and_then(|ln| {
        let desc = collect_descendants(&ln.element_id, &children_map);
        union_bounds(&desc, ln.bounds)
    });
    let contact = extract_active_chat_header(ax, ocr, None, list_bounds);

    let Some(list) = list_node else {
        if let Some(ocr_res) = ocr {
            let win = infer_ocr_window_bounds(ax, ocr_res, None);
            let pane = WindowBounds {
                x: win.x,
                y: win.y + win.height * 0.12,
                width: win.width,
                height: win.height * 0.78,
            };
            return (
                contact,
                fallback_messages_from_ocr(ocr_res, pane, mention_tokens, self_names),
            );
        }
        return (contact, Vec::new());
    };

    let raw_rows = direct_rows(list, &ax.nodes, &children_map);
    let mut rows: Vec<ParsedRow> = raw_rows
        .iter()
        .enumerate()
        .map(|(order, row)| {
            let (ax_text, bounds) = extract_row_ax_text(row, &children_map);
            ParsedRow {
                order,
                ax_text,
                bounds,
            }
        })
        .collect();
    rows.sort_by(|a, b| {
        let ay = a.bounds.map(|bb| bb.y).unwrap_or(f64::MAX);
        let by = b.bounds.map(|bb| bb.y).unwrap_or(f64::MAX);
        let ax_x = a.bounds.map(|bb| bb.x).unwrap_or(0.0);
        let bx_x = b.bounds.map(|bb| bb.x).unwrap_or(0.0);
        ay.total_cmp(&by)
            .then_with(|| ax_x.total_cmp(&bx_x))
            .then_with(|| a.order.cmp(&b.order))
    });

    if rows.is_empty() {
        if let (Some(ocr_res), Some(pane)) = (ocr, list_bounds) {
            return (
                contact,
                fallback_messages_from_ocr(ocr_res, pane, mention_tokens, self_names),
            );
        }
        return (contact, Vec::new());
    }

    let pane_bounds = list_bounds.or_else(|| {
        ocr.map(|o| infer_ocr_window_bounds(ax, o, None))
    });
    let pane_left = pane_bounds.map(|b| b.x).unwrap_or(0.0);
    let pane_width = pane_bounds.map(|b| b.width).unwrap_or(0.0);
    let pane_right = pane_left + pane_width;

    let bands = compute_row_bands(&rows);
    let mut current_time: Option<String> = None;
    let mut messages = Vec::new();
    let mut prev_band_bottom: Option<f64> = pane_bounds.map(|b| b.y - 2.0);

    for (idx, row) in rows.iter().enumerate() {
        if is_timestamp_divider(&row.ax_text) {
            current_time = Some(row.ax_text.trim().to_string());
            if let Some((_, bot)) = bands[idx] {
                prev_band_bottom = Some(bot);
            }
            continue;
        }

        let band_ocr_boxes: Vec<&OcrTextBox> = match (ocr, bands[idx]) {
            (Some(ocr_res), Some((y0, y1))) => {
                // Capture any OCR timestamp divider lying strictly in the gap above this row.
                if let Some(prev_bot) = prev_band_bottom {
                    for bx in &ocr_res.boxes {
                        if !bx.bounds.is_valid() {
                            continue;
                        }
                        let cx = bx.bounds.x + bx.bounds.width * 0.5;
                        let cy = bx.bounds.y + bx.bounds.height * 0.5;
                        if cx >= pane_left - 4.0
                            && (pane_width <= 1.0 || cx <= pane_right + 4.0)
                            && cy > prev_bot
                            && cy < y0
                            && is_timestamp_divider(&bx.text)
                        {
                            current_time = Some(bx.text.trim().to_string());
                        }
                    }
                }
                ocr_res
                    .boxes
                    .iter()
                    .filter(|bx| {
                        if bx.text.trim().is_empty() || !bx.bounds.is_valid() {
                            return false;
                        }
                        let cx = bx.bounds.x + bx.bounds.width * 0.5;
                        let cy = bx.bounds.y + bx.bounds.height * 0.5;
                        let in_x = pane_width <= 1.0
                            || (cx >= pane_left - 4.0 && cx <= pane_right + 4.0);
                        in_x && cy >= y0 && cy <= y1
                    })
                    .collect()
            }
            _ => Vec::new(),
        };

        if let Some((_, bot)) = bands[idx] {
            prev_band_bottom = Some(bot);
        }

        let ocr_lines = group_boxes_into_lines(band_ocr_boxes);
        let (ocr_sender, ocr_content, ocr_time, ocr_right) =
            analyze_ocr_lines(&ocr_lines, pane_left, pane_width);
        if let Some(t) = ocr_time {
            current_time = Some(t);
        }

        let ax_trimmed = row.ax_text.trim();
        let ax_usable = !ax_trimmed.is_empty() && !is_generic_placeholder(ax_trimmed);
        let (ax_sender, ax_body) = if ax_usable {
            match split_sender_prefix(ax_trimmed) {
                Some((s, c)) => (Some(s), c),
                None => (None, ax_trimmed.to_string()),
            }
        } else {
            (None, String::new())
        };

        let used_ocr_content = !ax_usable && !ocr_content.is_empty();
        let used_ocr_sender = ax_sender.is_none() && ocr_sender.is_some();
        let used_ocr_align = ocr_right && !ocr_lines.is_empty();

        let content = if ax_usable {
            ax_body
        } else if !ocr_content.is_empty() {
            ocr_content
        } else {
            ax_trimmed.to_string()
        };

        let mut is_self = ocr_right;
        let resolved_sender = match ocr_sender.or(ax_sender) {
            Some(s) => {
                if is_self_name(&s, self_names) {
                    is_self = true;
                }
                s
            }
            None if is_self => self_names
                .first()
                .cloned()
                .unwrap_or_else(|| "self".to_string()),
            None => String::new(),
        };

        if content.is_empty() && resolved_sender.is_empty() {
            continue;
        }

        let source = if used_ocr_content && ax_usable {
            "ax+ocr"
        } else if used_ocr_content {
            "ocr"
        } else if used_ocr_sender || used_ocr_align {
            "ax+ocr"
        } else {
            "ax"
        };

        let is_mention = check_content_mention(&content, mention_tokens, self_names);
        messages.push(ChatMessage {
            sender: resolved_sender,
            content,
            time: current_time.clone(),
            is_self,
            is_mention,
            source: source.to_string(),
            bounds: row.bounds,
        });
    }

    (contact, messages)
}

fn has_session_mention_badge(full_text: &str, mention_tokens: &[String]) -> bool {
    let lower = full_text.to_lowercase();
    let default_badges = [
        "[有人@我]",
        "[有人@你]",
        "[@我]",
        "[有人@所有人]",
        "[you were mentioned]",
        "[@me]",
        "[at me]",
        "[someone @me]",
        "[mentioned you]",
        "@所有人",
        "@all",
    ];
    for badge in default_badges {
        if lower.contains(badge) {
            return true;
        }
    }
    for tok in mention_tokens {
        let t = tok.trim();
        if !t.is_empty() && lower.contains(&t.to_lowercase()) {
            return true;
        }
    }
    false
}

/// Scans `session_list` `AXList` rows without clicking anything and returns sessions with mention badges.
pub fn parse_session_mentions(
    ax: &AxTreeResult,
    list_identifier: Option<&str>,
    mention_tokens: &[String],
) -> Vec<SessionMention> {
    let Some(list) = find_session_list(ax, list_identifier) else {
        return Vec::new();
    };
    let children_map = build_children_map(&ax.nodes);
    let rows = direct_rows(list, &ax.nodes, &children_map);

    let mut mentions = Vec::new();
    for row in rows {
        let desc = collect_descendants(&row.element_id, &children_map);
        let mut text_nodes: Vec<(&AxNode, String)> = Vec::new();
        if row.role == "AXStaticText" {
            if let Some(t) = node_primary_text(row) {
                text_nodes.push((row, t));
            }
        } else {
            for dn in &desc {
                if dn.role == "AXStaticText" {
                    if let Some(t) = node_primary_text(dn) {
                        text_nodes.push((dn, t));
                    }
                }
            }
            if text_nodes.is_empty() {
                if let Some(t) = node_primary_text(row) {
                    text_nodes.push((row, t));
                }
            }
        }

        text_nodes.sort_by(|a, b| {
            let ay = a.0.bounds.map(|bb| bb.y).unwrap_or(0.0);
            let by = b.0.bounds.map(|bb| bb.y).unwrap_or(0.0);
            let ax_x = a.0.bounds.map(|bb| bb.x).unwrap_or(0.0);
            let bx_x = b.0.bounds.map(|bb| bb.x).unwrap_or(0.0);
            ay.total_cmp(&by).then_with(|| ax_x.total_cmp(&bx_x))
        });

        let mut parts = Vec::new();
        for (_, raw) in &text_nodes {
            for line in raw.lines() {
                let t = line.trim();
                if !t.is_empty() {
                    parts.push(t.to_string());
                }
            }
        }
        if parts.is_empty() {
            continue;
        }
        let full_text = parts.join(" ");
        if !has_session_mention_badge(&full_text, mention_tokens) {
            continue;
        }

        let mut time: Option<String> = None;
        let mut non_time = Vec::new();
        for part in parts {
            if time.is_none() && is_timestamp_divider(&part) {
                time = Some(part);
            } else {
                non_time.push(part);
            }
        }

        let (contact, preview) = match non_time.as_slice() {
            [] => (String::new(), full_text),
            [only] => (only.clone(), only.clone()),
            [first, rest @ ..] => (first.clone(), rest.join(" ")),
        };

        let bounds = union_bounds(&desc, row.bounds);
        mentions.push(SessionMention {
            contact,
            preview,
            time,
            has_mention_badge: true,
            bounds,
        });
    }
    mentions
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ObservationQuality;

    fn mk_node(
        id: &str,
        parent: Option<&str>,
        depth: usize,
        role: &str,
        title: Option<&str>,
        value: Option<&str>,
        identifier: Option<&str>,
        bounds: Option<WindowBounds>,
    ) -> AxNode {
        AxNode {
            element_id: id.to_string(),
            parent_id: parent.map(ToString::to_string),
            depth,
            role: role.to_string(),
            subrole: None,
            title: title.map(ToString::to_string),
            value: value.map(ToString::to_string),
            description: None,
            placeholder: None,
            identifier: identifier.map(ToString::to_string),
            enabled: Some(true),
            focused: Some(false),
            selected: None,
            editable: Some(false),
            bounds,
            actions: Vec::new(),
        }
    }

    fn mk_tree(nodes: Vec<AxNode>) -> AxTreeResult {
        AxTreeResult {
            snapshot_id: "s1".to_string(),
            window_id: Some(10),
            nodes,
            truncated: false,
            has_unreadable_elements: false,
            quality: ObservationQuality::default(),
        }
    }

    fn wb(x: f64, y: f64, width: f64, height: f64) -> Option<WindowBounds> {
        Some(WindowBounds { x, y, width, height })
    }

    #[test]
    fn timestamp_divider_recognizes_common_formats_and_rejects_sentences() {
        assert!(is_timestamp_divider("09:41"));
        assert!(is_timestamp_divider("10:05:12"));
        assert!(is_timestamp_divider("昨天 18:30"));
        assert!(is_timestamp_divider("Yesterday"));
        assert!(is_timestamp_divider("Yesterday 09:15"));
        assert!(is_timestamp_divider("2026/12/26"));
        assert!(is_timestamp_divider("2026-12-26 14:20"));
        assert!(is_timestamp_divider("12月26日 下午 2:30"));
        assert!(is_timestamp_divider("9:41 AM"));
        assert!(is_timestamp_divider("周一 08:00"));

        assert!(!is_timestamp_divider("10:00 开会"));
        assert!(!is_timestamp_divider("今天天气真好"));
        assert!(!is_timestamp_divider("@所有人 下午三点开会"));
        assert!(!is_timestamp_divider("25:99"));
    }

    #[test]
    fn parses_wechat_ax_rows_with_dividers_and_ocr_sender_content_fusion() {
        let ax = mk_tree(vec![
            mk_node("hdr", None, 1, "AXStaticText", Some("研发群(12)"), None, Some("current_chat_name_label"), wb(280.0, 20.0, 200.0, 28.0)),
            mk_node("mlist", None, 1, "AXList", None, None, Some("chat_message_list"), wb(280.0, 60.0, 600.0, 540.0)),
            // Row 0: divider
            mk_node("r0", Some("mlist"), 2, "AXStaticText", None, Some("09:41"), None, wb(520.0, 70.0, 80.0, 20.0)),
            // Row 1: AX row omits sender name, OCR recovers Alice + @张帆 mention
            mk_node("r1", Some("mlist"), 2, "AXStaticText", Some("@张帆 请看下PR"), None, None, wb(290.0, 100.0, 580.0, 60.0)),
            // Row 2: AX row has generic placeholder, OCR recovers Bob + body
            mk_node("r2", Some("mlist"), 2, "AXStaticText", Some("[消息]"), None, None, wb(290.0, 175.0, 580.0, 60.0)),
            // Row 3: divider
            mk_node("r3", Some("mlist"), 2, "AXStaticText", None, Some("昨天 18:30"), None, wb(500.0, 250.0, 120.0, 20.0)),
            // Row 4: right-aligned self message
            mk_node("r4", Some("mlist"), 2, "AXStaticText", Some("好的，马上看"), None, None, wb(290.0, 280.0, 580.0, 48.0)),
            // Row 5: sender:content prefix in AX
            mk_node("r5", Some("mlist"), 2, "AXStaticText", Some("陈明: @所有人 下午三点开会"), None, None, wb(290.0, 340.0, 580.0, 48.0)),
        ]);

        let ocr = OcrResult {
            image_width: 1760,
            image_height: 1200,
            boxes: vec![
                OcrTextBox { text: "Alice".to_string(), bounds: wb(320.0, 105.0, 46.0, 16.0).unwrap(), confidence: 0.99 },
                OcrTextBox { text: "@张帆 请看下PR".to_string(), bounds: wb(320.0, 127.0, 160.0, 22.0).unwrap(), confidence: 0.98 },
                OcrTextBox { text: "Bob".to_string(), bounds: wb(320.0, 180.0, 38.0, 16.0).unwrap(), confidence: 0.99 },
                OcrTextBox { text: "接口联调已完成".to_string(), bounds: wb(320.0, 202.0, 150.0, 22.0).unwrap(), confidence: 0.97 },
                OcrTextBox { text: "好的，马上看".to_string(), bounds: wb(700.0, 294.0, 150.0, 22.0).unwrap(), confidence: 0.99 },
            ],
        };

        let (contact, msgs) = parse_chat_messages(
            &ax,
            Some(&ocr),
            None,
            &["@self".to_string()],
            &["张帆".to_string()],
        );
        assert_eq!(contact.as_deref(), Some("研发群(12)"));
        assert_eq!(msgs.len(), 4);

        assert_eq!(msgs[0].sender, "Alice");
        assert_eq!(msgs[0].content, "@张帆 请看下PR");
        assert_eq!(msgs[0].time.as_deref(), Some("09:41"));
        assert!(!msgs[0].is_self);
        assert!(msgs[0].is_mention);
        assert_eq!(msgs[0].source, "ax+ocr");

        assert_eq!(msgs[1].sender, "Bob");
        assert_eq!(msgs[1].content, "接口联调已完成");
        assert_eq!(msgs[1].time.as_deref(), Some("09:41"));
        assert!(!msgs[1].is_self);
        assert!(!msgs[1].is_mention);
        assert_eq!(msgs[1].source, "ocr");

        assert_eq!(msgs[2].content, "好的，马上看");
        assert_eq!(msgs[2].time.as_deref(), Some("昨天 18:30"));
        assert!(msgs[2].is_self);
        assert!(!msgs[2].is_mention);

        assert_eq!(msgs[3].sender, "陈明");
        assert_eq!(msgs[3].content, "@所有人 下午三点开会");
        assert_eq!(msgs[3].time.as_deref(), Some("昨天 18:30"));
        assert!(!msgs[3].is_self);
        assert!(msgs[3].is_mention);
    }

    #[test]
    fn parses_header_fallback_from_input_title_and_ocr() {
        let ax_input = mk_tree(vec![
            mk_node("inp", None, 1, "AXTextArea", Some("File Transfer"), None, Some("chat_input_field"), wb(280.0, 520.0, 600.0, 80.0)),
            mk_node("mlist", None, 1, "AXList", None, None, Some("chat_message_list"), wb(280.0, 60.0, 600.0, 440.0)),
        ]);
        let (c1, _) = parse_chat_messages(&ax_input, None, None, &[], &[]);
        assert_eq!(c1.as_deref(), Some("File Transfer"));

        let ax_no_hdr = mk_tree(vec![
            mk_node("mlist", None, 1, "AXList", None, None, Some("chat_message_list"), wb(280.0, 60.0, 600.0, 440.0)),
        ]);
        let ocr = OcrResult {
            image_width: 1760,
            image_height: 1200,
            boxes: vec![
                OcrTextBox { text: "文件传输助手".to_string(), bounds: wb(300.0, 22.0, 140.0, 24.0).unwrap(), confidence: 0.99 },
            ],
        };
        let (c2, _) = parse_chat_messages(&ax_no_hdr, Some(&ocr), None, &[], &[]);
        assert_eq!(c2.as_deref(), Some("文件传输助手"));
    }

    #[test]
    fn parses_session_list_mentions_without_touching_normal_sessions() {
        let ax = mk_tree(vec![
            mk_node("slist", None, 1, "AXList", None, None, Some("session_list"), wb(0.0, 60.0, 260.0, 540.0)),
            mk_node("s1", Some("slist"), 2, "AXRow", None, None, None, wb(0.0, 60.0, 260.0, 64.0)),
            mk_node("s1t1", Some("s1"), 3, "AXStaticText", Some("普通群聊"), None, None, wb(60.0, 68.0, 120.0, 20.0)),
            mk_node("s1t2", Some("s1"), 3, "AXStaticText", Some("收到"), None, None, wb(60.0, 92.0, 100.0, 18.0)),
            mk_node("s2", Some("slist"), 2, "AXRow", None, None, None, wb(0.0, 124.0, 260.0, 64.0)),
            mk_node("s2t1", Some("s2"), 3, "AXStaticText", Some("核心开发群"), None, None, wb(60.0, 132.0, 120.0, 20.0)),
            mk_node("s2t2", Some("s2"), 3, "AXStaticText", Some("10:05"), None, None, wb(200.0, 132.0, 48.0, 18.0)),
            mk_node("s2t3", Some("s2"), 3, "AXStaticText", Some("[有人@我] 请确认发版"), None, None, wb(60.0, 156.0, 180.0, 18.0)),
            mk_node("s3", Some("slist"), 2, "AXRow", None, None, None, wb(0.0, 188.0, 260.0, 64.0)),
            mk_node("s3t1", Some("s3"), 3, "AXStaticText", Some("Platform Team\n[You were mentioned] Alice: review PR\nYesterday"), None, None, wb(60.0, 196.0, 180.0, 48.0)),
            mk_node("mlist", None, 1, "AXList", None, None, Some("chat_message_list"), wb(280.0, 60.0, 600.0, 540.0)),
        ]);

        let mentions = parse_session_mentions(&ax, None, &["@custom".to_string()]);
        assert_eq!(mentions.len(), 2);
        assert_eq!(mentions[0].contact, "核心开发群");
        assert_eq!(mentions[0].time.as_deref(), Some("10:05"));
        assert!(mentions[0].preview.contains("[有人@我]"));
        assert!(mentions[0].has_mention_badge);

        assert_eq!(mentions[1].contact, "Platform Team");
        assert_eq!(mentions[1].time.as_deref(), Some("Yesterday"));
        assert!(mentions[1].preview.contains("[You were mentioned]"));
        assert!(mentions[1].has_mention_badge);
    }

    #[test]
    fn parses_ocr_only_fallback_when_ax_message_list_has_no_rows() {
        let ax = mk_tree(vec![
            mk_node("mlist", None, 1, "AXList", None, None, Some("chat_message_list"), wb(280.0, 60.0, 600.0, 500.0)),
        ]);
        let ocr = OcrResult {
            image_width: 1760,
            image_height: 1200,
            boxes: vec![
                OcrTextBox { text: "10:05".to_string(), bounds: wb(550.0, 80.0, 56.0, 18.0).unwrap(), confidence: 0.99 },
                OcrTextBox { text: "Alice".to_string(), bounds: wb(310.0, 120.0, 46.0, 16.0).unwrap(), confidence: 0.99 },
                OcrTextBox { text: "@所有人 下午三点开会".to_string(), bounds: wb(310.0, 142.0, 220.0, 22.0).unwrap(), confidence: 0.99 },
            ],
        };
        let (_, msgs) = parse_chat_messages(&ax, Some(&ocr), None, &[], &[]);
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].sender, "Alice");
        assert_eq!(msgs[0].content, "@所有人 下午三点开会");
        assert_eq!(msgs[0].time.as_deref(), Some("10:05"));
        assert!(msgs[0].is_mention);
        assert_eq!(msgs[0].source, "ocr");
    }
}
