#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentsMdItem {
    pub scope: String,
    pub path: String,
    pub content: String,
    pub tokens: usize,
}

fn default_user_invocable() -> bool {
    true
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillSummaryItem {
    pub name: String,
    pub scope: String,
    pub description: String,
    pub path: String,
    pub tokens: usize,
    #[serde(default)]
    pub disable_model_invocation: bool,
    #[serde(default = "default_user_invocable")]
    pub user_invocable: bool,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceInstructionsBreakdown {
    pub agents_md: Vec<AgentsMdItem>,
    pub skills: Vec<SkillSummaryItem>,
    pub agents_md_tokens: usize,
    pub skills_tokens: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_browser_env: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<ha_types::McpServerCatalogEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalBrowserCapabilities {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nn_browser_bin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ego_browser_bin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_chrome_bin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nn_browser_ego_profile_alias: Option<String>,
}
