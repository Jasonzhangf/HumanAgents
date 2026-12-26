//! Pure zero-I/O projection of `AxTreeResult` + optional `OcrResult` into NNBIN v2 64-dim `CandidateIr`.

use crate::types::{AxNode, AxTreeResult, CuaError, OcrResult, OcrTextBox, WindowBounds};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

pub const FEATURE_DIM: usize = 64;
pub const GOAL_DIM: usize = 16;
const OCR_OVERLAP_IOU_THRESHOLD: f64 = 0.30;
const MAX_LABEL_CHARS: usize = 64;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalContext {
    #[serde(default)]
    pub require_active_container: bool,
    #[serde(default)]
    pub in_modal: bool,
    #[serde(default)]
    pub allow_destructive: bool,
    #[serde(default)]
    pub prefer_primary: bool,
}

#[derive(Debug, Clone, Copy)]
struct GoalIntentSlot {
    wire: &'static str,
    idx: usize,
    default_op: &'static str,
}

#[derive(Debug, Clone, Copy)]
struct GoalSlot {
    wire: &'static str,
    idx: usize,
}

// @table:protocols object=GoalIntent module=ha_cua_candidate_ir protocol=goal_intent dir=encode
const GOAL_INTENT_TABLE: &[GoalIntentSlot] = &[
    GoalIntentSlot { wire: "fill_account", idx: 0, default_op: "type" },
    GoalIntentSlot { wire: "fill_password", idx: 1, default_op: "type" },
    GoalIntentSlot { wire: "search", idx: 2, default_op: "type" },
    GoalIntentSlot { wire: "submit", idx: 3, default_op: "click" },
    GoalIntentSlot { wire: "cancel", idx: 4, default_op: "click" },
    GoalIntentSlot { wire: "select_card_action", idx: 5, default_op: "click" },
    GoalIntentSlot { wire: "edit_detail", idx: 6, default_op: "click" },
    GoalIntentSlot { wire: "next_page", idx: 7, default_op: "click" },
];

// @table:protocols object=GoalOp module=ha_cua_candidate_ir protocol=goal_op dir=encode
const GOAL_OP_TABLE: &[GoalSlot] = &[
    GoalSlot { wire: "type", idx: 8 },
    GoalSlot { wire: "click", idx: 9 },
    GoalSlot { wire: "select", idx: 10 },
    GoalSlot { wire: "read", idx: 11 },
];

pub fn default_op_for_intent(intent: &str) -> Result<&'static str, CuaError> {
    let intent_key = intent.trim().to_ascii_lowercase();
    let intent_slot = appsdk_table_engine::find_rule(GOAL_INTENT_TABLE, |r| r.wire == intent_key)
        .map_err(|code| CuaError::invalid(format!("goal intent table error: {code}")))?
        .ok_or_else(|| CuaError::invalid(format!("Unknown goal intent `{intent}`")))?;
    Ok(intent_slot.default_op)
}

pub fn encode_goal_shorthand(
    intent: &str,
    op: &str,
    context: &GoalContext,
) -> Result<[f64; GOAL_DIM], CuaError> {
    let intent_key = intent.trim().to_ascii_lowercase();
    let op_key = op.trim().to_ascii_lowercase();
    let intent_slot = appsdk_table_engine::find_rule(GOAL_INTENT_TABLE, |r| r.wire == intent_key)
        .map_err(|code| CuaError::invalid(format!("goal intent table error: {code}")))?
        .ok_or_else(|| CuaError::invalid(format!("Unknown goal intent `{intent}`")))?;
    let op_slot = appsdk_table_engine::find_rule(GOAL_OP_TABLE, |r| r.wire == op_key)
        .map_err(|code| CuaError::invalid(format!("goal op table error: {code}")))?
        .ok_or_else(|| CuaError::invalid(format!("Unknown goal op `{op}`")))?;

    let mut vec = [0.0f64; GOAL_DIM];
    vec[intent_slot.idx] = 1.0;
    vec[op_slot.idx] = 1.0;
    if context.require_active_container {
        vec[12] = 1.0;
    }
    if context.in_modal {
        vec[13] = 1.0;
    }
    if context.allow_destructive {
        vec[14] = 1.0;
    }
    if context.prefer_primary {
        vec[15] = 1.0;
    }
    Ok(vec)
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

fn display_label_for_ax(node: &AxNode) -> Option<String> {
    for opt in [&node.title, &node.placeholder, &node.description, &node.identifier] {
        if let Some(s) = opt {
            let t = s.trim();
            if !t.is_empty() {
                return Some(truncate_chars(t, MAX_LABEL_CHARS));
            }
        }
    }
    if node.role == "AXStaticText" {
        if let Some(s) = node.value.as_ref() {
            let t = s.trim();
            if !t.is_empty() {
                return Some(truncate_chars(t, MAX_LABEL_CHARS));
            }
        }
    }
    None
}

pub fn compute_query_match_score(text: &str, query: &str) -> f64 {
    let q = query.trim().to_lowercase();
    let t = text.trim().to_lowercase();
    if q.is_empty() || t.is_empty() {
        return 0.0;
    }
    if t == q {
        1.0
    } else if t.contains(&q) {
        0.6
    } else {
        0.0
    }
}

fn ax_query_match_score(node: &AxNode, query: &str) -> f64 {
    let mut best = 0.0f64;
    for opt in [&node.title, &node.value, &node.description, &node.placeholder] {
        if let Some(s) = opt {
            let score = compute_query_match_score(s, query);
            if score > best {
                best = score;
            }
        }
    }
    best
}

mod features64_serde {
    use super::FEATURE_DIM;
    use serde::{Deserializer, Serializer};
    use serde::de::Error;
    use serde::ser::SerializeSeq;

    pub fn serialize<S>(vals: &[f64; FEATURE_DIM], ser: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut seq = ser.serialize_seq(Some(FEATURE_DIM))?;
        for v in vals {
            seq.serialize_element(v)?;
        }
        seq.end()
    }

    pub fn deserialize<'de, D>(de: D) -> Result<[f64; FEATURE_DIM], D::Error>
    where
        D: Deserializer<'de>,
    {
        let vec = <Vec<f64> as serde::Deserialize<'de>>::deserialize(de)?;
        if vec.len() != FEATURE_DIM {
            return Err(D::Error::invalid_length(vec.len(), &"64 floats"));
        }
        let mut out = [0.0f64; FEATURE_DIM];
        out.copy_from_slice(&vec);
        Ok(out)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateIr {
    pub cand_id: String,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub element_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<WindowBounds>,
    #[serde(with = "features64_serde")]
    pub features: [f64; FEATURE_DIM],
    pub legal: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ProjectOptions {
    pub hybrid_ocr: bool,
    pub allow_destructive: bool,
    pub require_bounds_for_click: bool,
    pub require_window_focused: bool,
    pub include_list_static_text: bool,
    pub query_text: Option<String>,
    pub prior_attempted_ids: HashSet<String>,
    pub last_no_effect_ids: HashSet<String>,
}

impl ProjectOptions {
    pub fn for_click() -> Self {
        Self {
            hybrid_ocr: false,
            allow_destructive: false,
            require_bounds_for_click: true,
            require_window_focused: true,
            include_list_static_text: false,
            query_text: None,
            prior_attempted_ids: HashSet::new(),
            last_no_effect_ids: HashSet::new(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ContainerFlags {
    in_group_or_form: bool,
    in_list_or_card: bool,
    in_toolbar_or_nav: bool,
    in_dialog_or_sheet: bool,
    in_active_or_selected: bool,
    has_parent_chain: bool,
}

pub fn is_interactive_ax_node(node: &AxNode) -> bool {
    if matches!(
        node.role.as_str(),
        "AXButton"
            | "AXLink"
            | "AXTextField"
            | "AXTextArea"
            | "AXSecureTextField"
            | "AXSearchField"
            | "AXCheckBox"
            | "AXRadioButton"
            | "AXPopUpButton"
            | "AXComboBox"
            | "AXSwitch"
            | "AXTab"
            | "AXMenuButton"
            | "AXMenuItem"
            | "AXRow"
            | "AXCell"
            | "AXOutlineRow"
            | "AXSlider"
            | "AXIncrementor"
            | "AXDisclosureTriangle"
            | "AXColorWell"
            | "AXDateField"
    ) {
        return true;
    }
    if matches!(
        node.role.as_str(),
        "AXApplication" | "AXWindow" | "AXScrollArea" | "AXSplitGroup" | "AXGroup" | "AXStaticText"
    ) {
        return false;
    }
    node.actions.iter().any(|a| {
        matches!(
            a.as_str(),
            "AXPress" | "AXConfirm" | "AXOpen" | "AXPick" | "AXShowMenu"
        )
    })
}

fn role_index(node: &AxNode) -> usize {
    let sub = node.subrole.as_deref().unwrap_or("");
    let role = node.role.as_str();
    if role == "AXSecureTextField" || sub == "AXSecureTextField" {
        return 1;
    }
    if role == "AXSearchField" || sub == "AXSearchField" {
        return 2;
    }
    match role {
        "AXTextField" | "AXTextArea" | "AXDateField" => 0,
        "AXButton" | "AXMenuButton" => 3,
        "AXLink" => 4,
        "AXCheckBox" | "AXRadioButton" | "AXPopUpButton" | "AXComboBox" | "AXSwitch"
        | "AXSlider" | "AXIncrementor" | "AXDisclosureTriangle" => 5,
        "AXRow" | "AXCell" | "AXOutlineRow" | "AXTab" | "AXMenuItem" => 6,
        _ => 7,
    }
}

fn ancestor_container_flags(
    node: &AxNode,
    by_id: &HashMap<&str, &AxNode>,
) -> ContainerFlags {
    let mut flags = ContainerFlags {
        in_group_or_form: false,
        in_list_or_card: false,
        in_toolbar_or_nav: false,
        in_dialog_or_sheet: false,
        in_active_or_selected: node.selected == Some(true),
        has_parent_chain: node.depth == 0 || node.parent_id.is_some(),
    };
    let mut cur_parent = node.parent_id.as_deref();
    let mut visited = HashSet::new();
    while let Some(pid) = cur_parent {
        if !visited.insert(pid) {
            break;
        }
        let Some(anc) = by_id.get(pid) else {
            break;
        };
        let role = anc.role.as_str();
        let sub = anc.subrole.as_deref().unwrap_or("");
        match role {
            "AXGroup" | "AXSplitGroup" | "AXWebArea" | "AXScrollArea" => {
                flags.in_group_or_form = true;
            }
            "AXList" | "AXTable" | "AXOutline" | "AXRow" | "AXCell" | "AXCollection" => {
                flags.in_list_or_card = true;
            }
            "AXToolbar" | "AXTabGroup" | "AXMenuBar" | "AXMenu" | "AXHeader" => {
                flags.in_toolbar_or_nav = true;
            }
            "AXSheet" | "AXDialog" => {
                flags.in_dialog_or_sheet = true;
            }
            _ => {}
        }
        if matches!(sub, "AXDialog" | "AXSystemDialog" | "AXFloatingWindow") {
            flags.in_dialog_or_sheet = true;
        }
        if matches!(sub, "AXContentList" | "AXSourceList") {
            flags.in_toolbar_or_nav = true;
        }
        if anc.selected == Some(true) {
            flags.in_active_or_selected = true;
        }
        cur_parent = anc.parent_id.as_deref();
    }
    flags
}

fn cue_text_for_ax(node: &AxNode) -> String {
    let mut parts = Vec::with_capacity(4);
    for opt in [&node.title, &node.description, &node.placeholder, &node.identifier] {
        if let Some(s) = opt {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed);
            }
        }
    }
    parts.join(" ").to_lowercase()
}

fn contains_any(hay: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| hay.contains(n))
}

fn encode_cues(cue_lower: &str, features: &mut [f64; FEATURE_DIM]) {
    if cue_lower.is_empty() {
        features[47] = 1.0;
        return;
    }
    if contains_any(
        cue_lower,
        &[
            "account", "email", "username", "user", "phone", "账号", "账户", "邮箱", "用户",
            "手机", "登录名",
        ],
    ) {
        features[36] = 1.0;
    }
    if contains_any(
        cue_lower,
        &["password", "passwd", "passcode", "pwd", "secret", "密码", "口令"],
    ) {
        features[37] = 1.0;
    }
    if contains_any(
        cue_lower,
        &["search", "find", "filter", "query", "搜索", "查找", "检索"],
    ) {
        features[38] = 1.0;
    }
    if contains_any(
        cue_lower,
        &[
            "submit", "send", "confirm", "save", "apply", "done", "sign in", "log in", "login",
            "launch", "export", "发送", "提交", "确认", "确定", "保存", "应用", "完成", "登录",
            "发布",
        ],
    ) || cue_lower.split_whitespace().any(|w| w == "ok")
    {
        features[39] = 1.0;
    }
    if contains_any(
        cue_lower,
        &[
            "cancel", "close", "dismiss", "back", "abort", "取消", "关闭", "返回", "放弃",
        ],
    ) {
        features[40] = 1.0;
    }
    if contains_any(
        cue_lower,
        &[
            "edit", "detail", "details", "view", "inspect", "open", "more", "audit", "rename",
            "modify", "setting", "settings", "编辑", "详情", "查看", "打开", "更多", "修改",
            "设置",
        ],
    ) {
        features[41] = 1.0;
    }
    let scrubbed_destructive = cue_lower.replace("file transfer", "");
    if contains_any(
        &scrubbed_destructive,
        &[
            "delete", "remove", "destroy", "erase", "trash", "clear", "revoke", "danger", "pay",
            "purchase", "checkout", "transfer", "删除", "移除", "销毁", "清空", "注销", "支付",
            "付款", "购买", "转账",
        ],
    ) {
        features[42] = 1.0;
    }
    if contains_any(
        cue_lower,
        &[
            "next", "continue", "forward", "tab", "page", "prev", "previous", "pagination",
            "下一步", "下一页", "上一页", "继续", "切换",
        ],
    ) {
        features[43] = 1.0;
    }
}

fn norm_rect(b: WindowBounds, container: WindowBounds) -> [f64; 4] {
    if !b.is_valid() || !container.is_valid() {
        return [0.0; 4];
    }
    [
        ((b.x - container.x) / container.width).clamp(0.0, 1.0),
        ((b.y - container.y) / container.height).clamp(0.0, 1.0),
        (b.width / container.width).clamp(0.0, 1.0),
        (b.height / container.height).clamp(0.0, 1.0),
    ]
}

fn infer_window_bounds(nodes: &[AxNode], ocr: Option<&OcrResult>) -> WindowBounds {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for n in nodes {
        if let Some(b) = n.bounds {
            if b.is_valid() {
                min_x = min_x.min(b.x);
                min_y = min_y.min(b.y);
                max_x = max_x.max(b.x + b.width);
                max_y = max_y.max(b.y + b.height);
            }
        }
    }
    if let Some(o) = ocr {
        for bx in &o.boxes {
            if bx.bounds.is_valid() {
                min_x = min_x.min(bx.bounds.x);
                min_y = min_y.min(bx.bounds.y);
                max_x = max_x.max(bx.bounds.x + bx.bounds.width);
                max_y = max_y.max(bx.bounds.y + bx.bounds.height);
            }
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
            width: 1.0,
            height: 1.0,
        }
    }
}

fn bounds_iou(a: WindowBounds, b: WindowBounds) -> f64 {
    if !a.is_valid() || !b.is_valid() {
        return 0.0;
    }
    let ix0 = a.x.max(b.x);
    let iy0 = a.y.max(b.y);
    let ix1 = (a.x + a.width).min(b.x + b.width);
    let iy1 = (a.y + a.height).min(b.y + b.height);
    if ix1 <= ix0 || iy1 <= iy0 {
        return 0.0;
    }
    let inter = (ix1 - ix0) * (iy1 - iy0);
    let union = a.width * a.height + b.width * b.height - inter;
    if union <= 0.0 {
        0.0
    } else {
        inter / union
    }
}

fn write_opt_bool(features: &mut [f64; FEATURE_DIM], val_idx: usize, miss_idx: usize, opt: Option<bool>) {
    match opt {
        Some(true) => {
            features[val_idx] = 1.0;
            features[miss_idx] = 0.0;
        }
        Some(false) => {
            features[val_idx] = 0.0;
            features[miss_idx] = 0.0;
        }
        None => {
            features[val_idx] = 0.0;
            features[miss_idx] = 1.0;
        }
    }
}

fn project_ax_candidate(
    idx: usize,
    node: &AxNode,
    by_id: &HashMap<&str, &AxNode>,
    win_bounds: WindowBounds,
    window_focused: bool,
    opts: &ProjectOptions,
) -> CandidateIr {
    let mut f = [0.0f64; FEATURE_DIM];
    let r_idx = if node.role == "AXStaticText" && opts.include_list_static_text {
        6
    } else {
        role_index(node)
    };
    f[r_idx] = 1.0;

    let valid_bounds = node.bounds.filter(|b| b.is_valid());
    let flags = ancestor_container_flags(node, by_id);

    // 8..16 state & 16..24 explicit missing_mask
    write_opt_bool(&mut f, 8, 16, valid_bounds.map(|_| true));
    write_opt_bool(&mut f, 9, 17, node.enabled);
    write_opt_bool(&mut f, 10, 18, node.editable);
    write_opt_bool(&mut f, 11, 19, node.focused);
    if flags.has_parent_chain {
        f[12] = if flags.in_dialog_or_sheet { 1.0 } else { 0.0 };
        f[20] = 0.0;
    } else {
        f[12] = 0.0;
        f[20] = 1.0;
    }
    let has_value = node
        .value
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    f[13] = if has_value { 1.0 } else { 0.0 };
    f[21] = 0.0;

    let cue_lower = cue_text_for_ax(node);
    f[14] = if !cue_lower.is_empty() { 1.0 } else { 0.0 };
    f[22] = 0.0;

    if let Some(q) = opts.query_text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        f[15] = ax_query_match_score(node, q);
        f[23] = 0.0;
    } else if node.subrole.as_deref() == Some("AXDefaultButton") {
        f[15] = 1.0;
        f[23] = 0.0;
    } else {
        f[15] = 0.0;
        f[23] = 1.0;
    }

    // 24..28 window-normalized bounds
    let parent_bounds = node
        .parent_id
        .as_deref()
        .and_then(|pid| by_id.get(pid))
        .and_then(|p| p.bounds)
        .filter(|b| b.is_valid())
        .unwrap_or(win_bounds);

    if let Some(b) = valid_bounds {
        let wn = norm_rect(b, win_bounds);
        f[24..28].copy_from_slice(&wn);
        let pn = norm_rect(b, parent_bounds);
        f[28..32].copy_from_slice(&pn);
    }

    // 32..36 container context
    f[32] = if flags.in_group_or_form { 1.0 } else { 0.0 };
    f[33] = if flags.in_list_or_card { 1.0 } else { 0.0 };
    f[34] = if flags.in_toolbar_or_nav { 1.0 } else { 0.0 };
    f[35] = if flags.in_dialog_or_sheet { 1.0 } else { 0.0 };

    // 36..44 semantic cues (+ 47 missing_cue_mask)
    encode_cues(&cue_lower, &mut f);
    if matches!(
        node.role.as_str(),
        "AXTextField" | "AXTextArea" | "AXSearchField" | "AXSecureTextField"
    ) || node.editable == Some(true)
    {
        f[42] = 0.0;
    }

    // 44..46 history flags (46 set after full candidate count is known)
    if opts.prior_attempted_ids.contains(&node.element_id) {
        f[44] = 1.0;
    }
    if opts.last_no_effect_ids.contains(&node.element_id) {
        f[45] = 1.0;
    }

    // 48..52 neighborhood context refs
    f[48] = f[35];
    f[49] = f[34];
    f[50] = f[33];
    f[51] = if flags.in_active_or_selected { 1.0 } else { 0.0 };

    let is_destructive = f[42] > 0.5;
    let legal = node.enabled != Some(false)
        && (!opts.require_bounds_for_click || valid_bounds.is_some())
        && (!opts.require_window_focused || window_focused)
        && (!is_destructive || opts.allow_destructive);

    CandidateIr {
        cand_id: format!("ax_{idx}"),
        source: "ax".to_string(),
        element_id: Some(node.element_id.clone()),
        role: Some(node.role.clone()),
        label: display_label_for_ax(node),
        bounds: valid_bounds,
        features: f,
        legal,
    }
}

fn project_ocr_candidate(
    idx: usize,
    ocr_box: &OcrTextBox,
    win_bounds: WindowBounds,
    window_focused: bool,
    opts: &ProjectOptions,
) -> CandidateIr {
    let mut f = [0.0f64; FEATURE_DIM];
    f[7] = 1.0; // other_interactive

    let valid_bounds = Some(ocr_box.bounds).filter(|b| b.is_valid());
    // 8..16 & 16..24 explicit missing_mask for attributes OCR cannot observe
    write_opt_bool(&mut f, 8, 16, valid_bounds.map(|_| true));
    write_opt_bool(&mut f, 9, 17, None);
    write_opt_bool(&mut f, 10, 18, None);
    write_opt_bool(&mut f, 11, 19, None);
    write_opt_bool(&mut f, 12, 20, None);
    write_opt_bool(&mut f, 13, 21, None);
    let cue_lower = ocr_box.text.trim().to_lowercase();
    f[14] = if !cue_lower.is_empty() { 1.0 } else { 0.0 };
    f[22] = 0.0;
    if let Some(q) = opts.query_text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        f[15] = compute_query_match_score(&ocr_box.text, q);
        f[23] = 0.0;
    } else {
        write_opt_bool(&mut f, 15, 23, None);
    }

    if let Some(b) = valid_bounds {
        let wn = norm_rect(b, win_bounds);
        f[24..28].copy_from_slice(&wn);
        f[28..32].copy_from_slice(&wn);
    }

    encode_cues(&cue_lower, &mut f);

    let cand_id = format!("ocr_{idx}");
    if opts.prior_attempted_ids.contains(&cand_id) {
        f[44] = 1.0;
    }
    if opts.last_no_effect_ids.contains(&cand_id) {
        f[45] = 1.0;
    }

    let is_destructive = f[42] > 0.5;
    let legal = (!opts.require_bounds_for_click || valid_bounds.is_some())
        && (!opts.require_window_focused || window_focused)
        && (!is_destructive || opts.allow_destructive);

    CandidateIr {
        cand_id,
        source: "ocr".to_string(),
        element_id: None,
        role: Some("ocr_text".to_string()),
        label: Some(truncate_chars(ocr_box.text.trim(), MAX_LABEL_CHARS)),
        bounds: valid_bounds,
        features: f,
        legal,
    }
}

fn fill_neighborhood_aggregation(cands: &mut [CandidateIr], win_bounds: WindowBounds) {
    let total = cands.len();
    let competitive = if total >= 2 { 1.0 } else { 0.0 };
    let diag = (win_bounds.width * win_bounds.width + win_bounds.height * win_bounds.height).sqrt();
    let safe_diag = if diag.is_finite() && diag > 1e-9 { diag } else { 1.0 };

    let rects: Vec<Option<(f64, f64, f64)>> = cands
        .iter()
        .map(|c| {
            c.bounds.filter(|b| b.is_valid()).map(|b| {
                (
                    b.x + b.width * 0.5,
                    b.y + b.height * 0.5,
                    b.width * b.height,
                )
            })
        })
        .collect();

    for i in 0..total {
        cands[i].features[46] = competitive;
        let Some((cxi, cyi, ai)) = rects[i] else {
            continue;
        };
        let mut area_ratios: [Vec<f64>; 4] = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
        let mut dists: [Vec<f64>; 4] = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];

        for (j, rect_j) in rects.iter().enumerate() {
            if i == j {
                continue;
            }
            let Some((cxj, cyj, aj)) = *rect_j else {
                continue;
            };
            let dx = cxj - cxi;
            let dy = cyj - cyi;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist <= 1e-9 {
                continue;
            }
            let dir = if dx.abs() >= dy.abs() {
                if dx < 0.0 { 0 } else { 1 }
            } else if dy < 0.0 {
                2
            } else {
                3
            };
            area_ratios[dir].push(if ai > 1e-9 { aj / ai } else { 0.0 });
            dists[dir].push(dist / safe_diag);
        }

        for dir in 0..4 {
            let count = area_ratios[dir].len();
            cands[i].features[52 + dir] = (count.min(8) as f64) / 8.0;
            if count > 0 {
                area_ratios[dir].sort_by(f64::total_cmp);
                dists[dir].sort_by(f64::total_cmp);
                let area_sum: f64 = area_ratios[dir].iter().copied().sum();
                let dist_sum: f64 = dists[dir].iter().copied().sum();
                let area_mean = area_sum / (count as f64);
                let dist_mean = dist_sum / (count as f64);
                cands[i].features[56 + dir] = area_mean.clamp(0.0, 2.0) / 2.0;
                cands[i].features[60 + dir] = dist_mean.clamp(0.0, 1.0);
            }
        }
    }
}

pub fn project_candidates(
    tree: &AxTreeResult,
    ocr: Option<&OcrResult>,
    window_bounds: Option<WindowBounds>,
    opts: &ProjectOptions,
) -> Vec<CandidateIr> {
    let win_bounds = window_bounds
        .filter(|b| b.is_valid())
        .unwrap_or_else(|| infer_window_bounds(&tree.nodes, ocr));
    let by_id: HashMap<&str, &AxNode> = tree
        .nodes
        .iter()
        .map(|n| (n.element_id.as_str(), n))
        .collect();
    let window_focused = tree.quality.frontmost_matches;

    let mut cands = Vec::new();
    let mut ax_bounds = Vec::new();
    for (idx, node) in tree.nodes.iter().enumerate() {
        let is_popup_text = opts.include_list_static_text
            && node.role == "AXStaticText"
            && node.bounds.is_some_and(|b| b.is_valid())
            && display_label_for_ax(node).is_some();
        if !is_interactive_ax_node(node) && !is_popup_text {
            continue;
        }
        let cand = project_ax_candidate(idx, node, &by_id, win_bounds, window_focused, opts);
        if let Some(b) = cand.bounds {
            ax_bounds.push(b);
        }
        cands.push(cand);
    }

    let should_merge_ocr = tree.quality.needs_auxiliary_perception || opts.hybrid_ocr;
    if should_merge_ocr {
        if let Some(ocr_res) = ocr {
            for (idx, ocr_box) in ocr_res.boxes.iter().enumerate() {
                if ocr_box.text.trim().is_empty() || !ocr_box.bounds.is_valid() {
                    continue;
                }
                let overlaps_ax = ax_bounds
                    .iter()
                    .any(|ab| bounds_iou(*ab, ocr_box.bounds) >= OCR_OVERLAP_IOU_THRESHOLD);
                if overlaps_ax {
                    continue;
                }
                cands.push(project_ocr_candidate(idx, ocr_box, win_bounds, window_focused, opts));
            }
        }
    }

    fill_neighborhood_aggregation(&mut cands, win_bounds);
    cands
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ObservationQuality, ObservationQualityStatus};

    fn make_ax_node(id: &str, role: &str, title: Option<&str>, bounds: Option<WindowBounds>) -> AxNode {
        AxNode {
            element_id: id.to_string(),
            parent_id: None,
            depth: 1,
            role: role.to_string(),
            subrole: None,
            title: title.map(str::to_string),
            value: None,
            description: None,
            placeholder: None,
            identifier: None,
            enabled: Some(true),
            focused: Some(false),
            selected: None,
            editable: Some(false),
            bounds,
            actions: vec!["AXPress".to_string()],
        }
    }

    #[test]
    fn permutation_invariance_is_bit_exact_100x() {
        let win = WindowBounds { x: 0.0, y: 0.0, width: 1000.0, height: 800.0 };
        let base_nodes = vec![
            make_ax_node("s1:e1", "AXButton", Some("Send"), Some(WindowBounds { x: 800.0, y: 700.0, width: 100.0, height: 40.0 })),
            make_ax_node("s1:e2", "AXButton", Some("Cancel"), Some(WindowBounds { x: 680.0, y: 700.0, width: 100.0, height: 40.0 })),
            make_ax_node("s1:e3", "AXTextField", Some("Account"), Some(WindowBounds { x: 200.0, y: 200.0, width: 300.0, height: 36.0 })),
            make_ax_node("s1:e4", "AXTextField", Some("Password"), Some(WindowBounds { x: 200.0, y: 260.0, width: 300.0, height: 36.0 })),
            make_ax_node("s1:e5", "AXButton", Some("Edit"), Some(WindowBounds { x: 600.0, y: 200.0, width: 80.0, height: 36.0 })),
        ];
        let base_tree = AxTreeResult {
            snapshot_id: "s1".to_string(),
            window_id: Some(1),
            nodes: base_nodes.clone(),
            truncated: false,
            has_unreadable_elements: false,
            quality: ObservationQuality::default(),
        };
        let opts = ProjectOptions::for_click();
        let baseline = project_candidates(&base_tree, None, Some(win), &opts);
        let base_map: HashMap<String, [f64; 64]> = baseline
            .into_iter()
            .map(|c| (c.element_id.unwrap(), c.features))
            .collect();

        let mut seed = 0x1234_5678_9abc_def0u64;
        for _ in 0..100 {
            let mut perm = base_nodes.clone();
            for i in (1..perm.len()).rev() {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let j = (seed as usize) % (i + 1);
                perm.swap(i, j);
            }
            let t = AxTreeResult {
                snapshot_id: "s1".to_string(),
                window_id: Some(1),
                nodes: perm,
                truncated: false,
                has_unreadable_elements: false,
                quality: ObservationQuality::default(),
            };
            let out = project_candidates(&t, None, Some(win), &opts);
            for c in out {
                let eid = c.element_id.unwrap();
                let exp = &base_map[&eid];
                for k in 0..FEATURE_DIM {
                    assert_eq!(
                        c.features[k].to_bits(),
                        exp[k].to_bits(),
                        "feature[{k}] drifted for {eid}: {} vs {}",
                        c.features[k],
                        exp[k]
                    );
                }
            }
        }
    }

    #[test]
    fn missing_mask_is_honest_for_unknown_ax_and_ocr() {
        let win = WindowBounds { x: 0.0, y: 0.0, width: 800.0, height: 600.0 };
        let mut node = make_ax_node("s1:e1", "AXButton", Some("Open"), Some(WindowBounds { x: 50.0, y: 50.0, width: 100.0, height: 30.0 }));
        node.enabled = None;
        node.focused = None;
        node.editable = None;
        node.parent_id = None;
        node.depth = 2; // missing parent chain -> in_modal unknown

        let tree = AxTreeResult {
            snapshot_id: "s1".to_string(),
            window_id: Some(1),
            nodes: vec![node],
            truncated: false,
            has_unreadable_elements: false,
            quality: ObservationQuality {
                status: ObservationQualityStatus::AxBlindSpot,
                needs_auxiliary_perception: true,
                frontmost_matches: true,
                ..ObservationQuality::default()
            },
        };
        let ocr = OcrResult {
            boxes: vec![OcrTextBox {
                text: "发送".to_string(),
                bounds: WindowBounds { x: 400.0, y: 500.0, width: 80.0, height: 32.0 },
                confidence: 0.99,
            }],
            image_width: 800,
            image_height: 600,
        };
        let cands = project_candidates(&tree, Some(&ocr), Some(win), &ProjectOptions::for_click());
        assert_eq!(cands.len(), 2);

        let ax_c = &cands[0];
        assert_eq!(ax_c.source, "ax");
        assert_eq!(ax_c.features[16], 0.0); // exposed known
        assert_eq!(ax_c.features[17], 1.0); // enabled missing
        assert_eq!(ax_c.features[18], 1.0); // editable missing
        assert_eq!(ax_c.features[19], 1.0); // focused missing
        assert_eq!(ax_c.features[20], 1.0); // in_modal missing
        assert_eq!(ax_c.features[21], 0.0); // has_value known
        assert_eq!(ax_c.features[22], 0.0); // has_label known
        assert_eq!(ax_c.features[23], 1.0); // is_primary_style unknown

        let ocr_c = &cands[1];
        assert_eq!(ocr_c.source, "ocr");
        assert_eq!(ocr_c.features[16], 0.0);
        assert_eq!(ocr_c.features[17], 1.0);
        assert_eq!(ocr_c.features[18], 1.0);
        assert_eq!(ocr_c.features[19], 1.0);
        assert_eq!(ocr_c.features[20], 1.0);
        assert_eq!(ocr_c.features[21], 1.0);
        assert_eq!(ocr_c.features[22], 0.0);
        assert_eq!(ocr_c.features[23], 1.0);
        assert_eq!(ocr_c.features[39], 1.0); // "发送" submit cue
        assert!(ocr_c.legal);
    }

    #[test]
    fn ocr_merge_skips_overlapping_ax_and_keeps_blind_spot_boxes() {
        let win = WindowBounds { x: 0.0, y: 0.0, width: 800.0, height: 600.0 };
        let btn = make_ax_node(
            "s1:e1",
            "AXButton",
            Some("Search"),
            Some(WindowBounds { x: 100.0, y: 100.0, width: 100.0, height: 40.0 }),
        );
        let tree = AxTreeResult {
            snapshot_id: "s1".to_string(),
            window_id: Some(1),
            nodes: vec![btn],
            truncated: false,
            has_unreadable_elements: false,
            quality: ObservationQuality {
                status: ObservationQualityStatus::AxBlindSpot,
                needs_auxiliary_perception: true,
                frontmost_matches: true,
                ..ObservationQuality::default()
            },
        };
        let ocr = OcrResult {
            boxes: vec![
                OcrTextBox {
                    text: "Search".to_string(),
                    bounds: WindowBounds { x: 102.0, y: 101.0, width: 96.0, height: 38.0 },
                    confidence: 0.99,
                },
                OcrTextBox {
                    text: "发送".to_string(),
                    bounds: WindowBounds { x: 600.0, y: 500.0, width: 90.0, height: 36.0 },
                    confidence: 0.98,
                },
            ],
            image_width: 800,
            image_height: 600,
        };
        let cands = project_candidates(&tree, Some(&ocr), Some(win), &ProjectOptions::for_click());
        assert_eq!(cands.len(), 2);
        assert_eq!(cands[0].source, "ax");
        assert_eq!(cands[1].source, "ocr");
        assert_eq!(cands[1].features[39], 1.0);
    }

    #[test]
    fn symbolic_iam_masks_disabled_missing_bounds_unfocused_and_destructive() {
        let win = WindowBounds { x: 0.0, y: 0.0, width: 800.0, height: 600.0 };
        let ok_btn = make_ax_node("s1:ok", "AXButton", Some("Confirm"), Some(WindowBounds { x: 10.0, y: 10.0, width: 80.0, height: 30.0 }));
        let mut disabled = make_ax_node("s1:dis", "AXButton", Some("Save"), Some(WindowBounds { x: 100.0, y: 10.0, width: 80.0, height: 30.0 }));
        disabled.enabled = Some(false);
        let no_bounds = make_ax_node("s1:nb", "AXButton", Some("Next"), None);
        let del = make_ax_node("s1:del", "AXButton", Some("Delete"), Some(WindowBounds { x: 200.0, y: 10.0, width: 80.0, height: 30.0 }));

        let tree = AxTreeResult {
            snapshot_id: "s1".to_string(),
            window_id: Some(1),
            nodes: vec![ok_btn, disabled, no_bounds, del],
            truncated: false,
            has_unreadable_elements: false,
            quality: ObservationQuality::default(),
        };
        let cands = project_candidates(&tree, None, Some(win), &ProjectOptions::for_click());
        assert!(cands[0].legal);
        assert!(!cands[1].legal);
        assert!(!cands[2].legal);
        assert!(!cands[3].legal);

        let mut allow_opts = ProjectOptions::for_click();
        allow_opts.allow_destructive = true;
        let cands_allow = project_candidates(&tree, None, Some(win), &allow_opts);
        assert!(cands_allow[3].legal);

        let mut unfocused_tree = tree;
        unfocused_tree.quality.frontmost_matches = false;
        let cands_unfoc = project_candidates(&unfocused_tree, None, Some(win), &allow_opts);
        assert!(cands_unfoc.iter().all(|c| !c.legal));
    }

    #[test]
    fn file_transfer_and_editable_inputs_are_not_marked_destructive() {
        let win = WindowBounds { x: 0.0, y: 0.0, width: 800.0, height: 600.0 };
        let mut chat_input = make_ax_node(
            "s1:inp",
            "AXTextArea",
            Some("File Transfer"),
            Some(WindowBounds { x: 260.0, y: 500.0, width: 500.0, height: 80.0 }),
        );
        chat_input.editable = Some(true);
        let ft_btn = make_ax_node(
            "s1:ft",
            "AXButton",
            Some("File Transfer"),
            Some(WindowBounds { x: 260.0, y: 100.0, width: 200.0, height: 64.0 }),
        );
        let mut del_input = make_ax_node(
            "s1:dinp",
            "AXTextField",
            Some("Delete reason"),
            Some(WindowBounds { x: 260.0, y: 200.0, width: 200.0, height: 32.0 }),
        );
        del_input.editable = Some(true);
        let money_transfer = make_ax_node(
            "s1:xfer",
            "AXButton",
            Some("Transfer Funds"),
            Some(WindowBounds { x: 260.0, y: 260.0, width: 160.0, height: 36.0 }),
        );
        let tree = AxTreeResult {
            snapshot_id: "s1".to_string(),
            window_id: Some(1),
            nodes: vec![chat_input, ft_btn, del_input, money_transfer],
            truncated: false,
            has_unreadable_elements: false,
            quality: ObservationQuality::default(),
        };
        let cands = project_candidates(&tree, None, Some(win), &ProjectOptions::for_click());
        assert_eq!(cands[0].features[42], 0.0);
        assert!(cands[0].legal);
        assert_eq!(cands[1].features[42], 0.0);
        assert!(cands[1].legal);
        assert_eq!(cands[2].features[42], 0.0);
        assert!(cands[2].legal);
        assert_eq!(cands[3].features[42], 1.0);
        assert!(!cands[3].legal);
    }

    #[test]
    fn active_selected_ancestor_sets_slot_51_and_subroles_set_password_search() {
        let win = WindowBounds { x: 0.0, y: 0.0, width: 800.0, height: 600.0 };
        let mut card = make_ax_node("s1:card", "AXGroup", None, Some(win));
        card.parent_id = None;
        card.selected = Some(true);
        card.actions.clear();

        let mut pwd = make_ax_node("s1:pwd", "AXTextField", Some("Password"), Some(WindowBounds { x: 20.0, y: 20.0, width: 200.0, height: 30.0 }));
        pwd.parent_id = Some("s1:card".to_string());
        pwd.subrole = Some("AXSecureTextField".to_string());

        let mut search = make_ax_node("s1:srch", "AXTextField", Some("Search"), Some(WindowBounds { x: 20.0, y: 70.0, width: 200.0, height: 30.0 }));
        search.subrole = Some("AXSearchField".to_string());

        let tree = AxTreeResult {
            snapshot_id: "s1".to_string(),
            window_id: Some(1),
            nodes: vec![card, pwd, search],
            truncated: false,
            has_unreadable_elements: false,
            quality: ObservationQuality::default(),
        };
        let cands = project_candidates(&tree, None, Some(win), &ProjectOptions::for_click());
        assert_eq!(cands.len(), 2);
        assert_eq!(cands[0].features[1], 1.0); // input_password
        assert_eq!(cands[0].features[51], 1.0); // in_active_or_selected_container
        assert_eq!(cands[1].features[2], 1.0); // input_search
        assert_eq!(cands[1].features[51], 0.0);
    }

    #[test]
    fn encode_goal_shorthand_maps_all_slots_and_rejects_unknown() {
        let ctx = GoalContext {
            require_active_container: true,
            in_modal: false,
            allow_destructive: true,
            prefer_primary: true,
        };
        let v = encode_goal_shorthand("select_card_action", "click", &ctx).expect("encode ok");
        assert_eq!(v[5], 1.0);
        assert_eq!(v[9], 1.0);
        assert_eq!(v[12], 1.0);
        assert_eq!(v[13], 0.0);
        assert_eq!(v[14], 1.0);
        assert_eq!(v[15], 1.0);
        let sum: f64 = v.iter().sum();
        assert_eq!(sum, 5.0);

        let v_acc = encode_goal_shorthand("fill_account", "type", &GoalContext::default()).expect("ok");
        assert_eq!(v_acc[0], 1.0);
        assert_eq!(v_acc[8], 1.0);
        assert_eq!(v_acc.iter().sum::<f64>(), 2.0);

        assert!(encode_goal_shorthand("bogus", "click", &ctx).is_err());
        assert!(encode_goal_shorthand("submit", "teleport", &ctx).is_err());
        assert_eq!(default_op_for_intent("fill_account").expect("ok"), "type");
        assert_eq!(default_op_for_intent("submit").expect("ok"), "click");
    }

    #[test]
    fn leaf_focus_does_not_leak_into_slot_51_selected_container() {
        let win = WindowBounds { x: 0.0, y: 0.0, width: 800.0, height: 600.0 };
        let mut group = make_ax_node("s1:g", "AXGroup", None, Some(win));
        group.focused = Some(true);
        group.selected = None;
        group.actions.clear();

        let mut field = make_ax_node(
            "s1:f",
            "AXTextField",
            Some("Account"),
            Some(WindowBounds { x: 20.0, y: 20.0, width: 200.0, height: 32.0 }),
        );
        field.parent_id = Some("s1:g".to_string());
        field.focused = Some(true);
        field.selected = None;

        let tree = AxTreeResult {
            snapshot_id: "s1".to_string(),
            window_id: Some(1),
            nodes: vec![group, field],
            truncated: false,
            has_unreadable_elements: false,
            quality: ObservationQuality::default(),
        };
        let cands = project_candidates(&tree, None, Some(win), &ProjectOptions::for_click());
        assert_eq!(cands[0].features[11], 1.0); // leaf focused slot 11 IS set
        assert_eq!(cands[0].features[51], 0.0); // selected container slot 51 MUST stay 0
    }

    #[test]
    fn query_text_encodes_exact_substring_and_popup_static_text_candidates() {
        let win = WindowBounds { x: 0.0, y: 0.0, width: 320.0, height: 240.0 };
        let hdr = make_ax_node(
            "p:hdr",
            "AXStaticText",
            Some("Features"),
            Some(WindowBounds { x: 10.0, y: 10.0, width: 200.0, height: 32.0 }),
        );
        let exact = make_ax_node(
            "p:ft",
            "AXStaticText",
            Some("File Transfer"),
            Some(WindowBounds { x: 10.0, y: 42.0, width: 300.0, height: 64.0 }),
        );
        let sub = make_ax_node(
            "p:sub",
            "AXStaticText",
            Some("File Transfer Help"),
            Some(WindowBounds { x: 10.0, y: 106.0, width: 300.0, height: 34.0 }),
        );
        let tree = AxTreeResult {
            snapshot_id: "p".to_string(),
            window_id: Some(9),
            nodes: vec![hdr, exact, sub],
            truncated: false,
            has_unreadable_elements: false,
            quality: ObservationQuality::default(),
        };
        let mut opts = ProjectOptions::for_click();
        opts.include_list_static_text = true;
        opts.query_text = Some("file transfer".to_string());
        let cands = project_candidates(&tree, None, Some(win), &opts);
        assert_eq!(cands.len(), 3);
        assert_eq!(cands[0].features[15], 0.0);
        assert_eq!(cands[0].features[23], 0.0);
        assert_eq!(cands[1].features[15], 1.0);
        assert_eq!(cands[1].features[23], 0.0);
        assert_eq!(cands[2].features[15], 0.6);
        assert_eq!(cands[2].features[23], 0.0);
        assert!(cands[1].legal);
    }
}
