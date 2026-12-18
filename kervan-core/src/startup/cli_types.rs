// Parsed CLI options and launch action types (split from startup.rs).
use super::*;

/// Parsed daemon launch options (CLI flags + resolved sandbox config).
#[derive(Clone, Debug)]
pub(crate) struct CliOptions {
    pub(crate) is_daemon: bool,
    pub(crate) cwd_str: String,
    pub(crate) cli_resume_session_id: Option<String>,
    pub(crate) cli_thinking_config: ThinkingConfig,
    pub(crate) sandbox_config: Option<Arc<engine::sandbox::SandboxConfig>>,
    pub(crate) config_path: Option<PathBuf>,
    pub(crate) cli_model: Option<String>,
    pub(crate) cli_profile: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) enum CliAction {
    Run(CliOptions),
    Version,
    Help,
}
