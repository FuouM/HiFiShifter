//! Agent MCP preferences (the `ui.mcp` section of `app_config.json`).

/// Persisted Agent MCP preferences. The app settings window writes its own fields and the plug-in
/// writes `plugin_token_enabled`; MCP tools cannot change them. Defaults: no access token, not
/// started with the app, read-only permissions.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct McpSettings {
    /// Whether HTTP requests must carry the Bearer token generated on enable.
    #[serde(default)]
    pub token_enabled: bool,
    /// Access-token preference of the plug-in Hub (independent of the app's `token_enabled`).
    #[serde(default)]
    pub plugin_token_enabled: bool,
    /// Whether to enable MCP when the app starts.
    #[serde(default)]
    pub start_on_launch: bool,
    /// Preferred local loopback port. Omitted in old configs => 39393;
    /// explicit null => OS-assigned ephemeral port.
    #[serde(default = "default_mcp_preferred_port")]
    pub preferred_port: Option<u16>,
    /// Persisted copy of the `McpControl` permission switches.
    #[serde(default)]
    pub permissions: McpPermissionSettings,
}

fn default_mcp_preferred_port() -> Option<u16> {
    Some(39393)
}

impl Default for McpSettings {
    fn default() -> Self {
        Self {
            token_enabled: false,
            plugin_token_enabled: false,
            start_on_launch: false,
            preferred_port: default_mcp_preferred_port(),
            permissions: McpPermissionSettings::default(),
        }
    }
}

/// Persisted MCP permission switches; field names match the in-app permission state.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct McpPermissionSettings {
    #[serde(default)]
    pub edit_project: bool,
    #[serde(default)]
    pub control_ui: bool,
    #[serde(default)]
    pub allow_overwrite: bool,
    #[serde(default)]
    pub file_roots: Vec<String>,
}
