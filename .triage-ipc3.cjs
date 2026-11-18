const fs=require('fs');
// ── pr.rs ──
let t=fs.readFileSync('kervan-core/src/engine/git_integration/pr.rs','utf8');
const eol=t.includes('\r\n')?'\r\n':'\n';
if(eol!=='\n')t=t.split(eol).join('\n');
function must(a,b){ if(!t.includes(a)){ console.error('MISS pr: '+JSON.stringify(a.slice(0,70))); process.exitCode=1; return;} t=t.split(a).join(b); }

must([
'    pub async fn create_pr(',
'        title: &str,',
'        body: Option<&str>,',
'        base: Option<&str>,',
'    ) -> Result<PrInfo, GitIntegrationError> {',
'        Self::ensure_gh().await?;',
'        Self::ensure_git_repo().await?;',
].join('\n'),
[
'    pub async fn create_pr(',
'        title: &str,',
'        body: Option<&str>,',
'        base: Option<&str>,',
'        head: Option<&str>,',
'        cwd: Option<&std::path::Path>,',
'    ) -> Result<PrInfo, GitIntegrationError> {',
'        Self::ensure_gh().await?;',
'        Self::ensure_git_repo_in(cwd).await?;',
].join('\n'));

must([
'        if let Some(b) = base {',
'            dynamic_args.push("--base".to_string());',
'            dynamic_args.push(b.to_string());',
'        }',
'',
'        // Build the full args slice',
'        let dynamic_refs: Vec<&str> = dynamic_args.iter().map(|s| s.as_str()).collect();',
'        let all_args: Vec<&str> = args.iter().chain(dynamic_refs.iter()).copied().collect();',
'',
'        let output = run_command_async("gh", &all_args, None)',
].join('\n'),
[
'        if let Some(b) = base {',
'            dynamic_args.push("--base".to_string());',
'            dynamic_args.push(b.to_string());',
'        }',
'        if let Some(h) = head {',
'            dynamic_args.push("--head".to_string());',
'            dynamic_args.push(h.to_string());',
'        }',
'',
'        // Build the full args slice',
'        let dynamic_refs: Vec<&str> = dynamic_args.iter().map(|s| s.as_str()).collect();',
'        let all_args: Vec<&str> = args.iter().chain(dynamic_refs.iter()).copied().collect();',
'',
'        // #456: the PR is created in the caller\'s session workspace, never',
'        // the daemon process cwd.',
'        let output = run_command_async("gh", &all_args, cwd)',
].join('\n'));

must([
'    pub async fn list_prs(state: Option<&str>) -> Result<Vec<PrInfo>, GitIntegrationError> {',
'        Self::ensure_gh().await?;',
'        Self::ensure_git_repo().await?;',
].join('\n'),
[
'    pub async fn list_prs(',
'        state: Option<&str>,',
'        cwd: Option<&std::path::Path>,',
'    ) -> Result<Vec<PrInfo>, GitIntegrationError> {',
'        Self::ensure_gh().await?;',
'        Self::ensure_git_repo_in(cwd).await?;',
].join('\n'));

must([
'        let output = run_command_async("gh", &all_args, None)',
'            .await',
'            .map_err(GitIntegrationError::IoError)?;',
'',
'        if !output.success() {',
'            let stderr_lower = output.stderr.to_lowercase();',
'',
'            if stderr_lower.contains("auth") || stderr_lower.contains("unauthorized") {',
'                return Err(GitIntegrationError::AuthenticationFailed);',
'            }',
'            if stderr_lower.contains("conflict") {',
'                return Err(GitIntegrationError::MergeConflict);',
'            }',
'            return Err(GitIntegrationError::CommandFailed(output.stderr));',
'        }',
'',
'        let pr: PrInfo = serde_json::from_str(output.stdout.trim())?;',
'        Ok(pr)',
'    }',
'',
'    /// List pull requests with optional state filter.',
].join('\n'),
[
'        // #456: listed in the caller\'s session workspace.',
'        let output = run_command_async("gh", &all_args, cwd)',
'            .await',
'            .map_err(GitIntegrationError::IoError)?;',
'',
'        if !output.success() {',
'            let stderr_lower = output.stderr.to_lowercase();',
'',
'            if stderr_lower.contains("auth") || stderr_lower.contains("unauthorized") {',
'                return Err(GitIntegrationError::AuthenticationFailed);',
'            }',
'            if stderr_lower.contains("conflict") {',
'                return Err(GitIntegrationError::MergeConflict);',
'            }',
'            return Err(GitIntegrationError::CommandFailed(output.stderr));',
'        }',
'',
'        let pr: PrInfo = serde_json::from_str(output.stdout.trim())?;',
'        Ok(pr)',
'    }',
'',
'    /// List pull requests with optional state filter.',
].join('\n'));

must([
'    async fn ensure_git_repo() -> Result<(), GitIntegrationError> {',
'        let output = run_command_async("git", &["rev-parse", "--is-inside-work-tree"], None)',
'            .await',
'            .map_err(|_| GitIntegrationError::NotAGitRepo)?;',
'        if !output.success() {',
'            return Err(GitIntegrationError::NotAGitRepo);',
'        }',
'        Ok(())',
'    }',
].join('\n'),
[
'    async fn ensure_git_repo() -> Result<(), GitIntegrationError> {',
'        Self::ensure_git_repo_in(None).await',
'    }',
'',
'    /// #456: the repo check runs in the CALLER\'s workspace.',
'    async fn ensure_git_repo_in(cwd: Option<&std::path::Path>) -> Result<(), GitIntegrationError> {',
'        let output =',
'            run_command_async("git", &["rev-parse", "--is-inside-work-tree"], cwd)',
'                .await',
'                .map_err(|_| GitIntegrationError::NotAGitRepo)?;',
'        if !output.success() {',
'            return Err(GitIntegrationError::NotAGitRepo);',
'        }',
'        Ok(())',
'    }',
].join('\n'));

if(eol!=='\n')t=t.split('\n').join(eol);
fs.writeFileSync('kervan-core/src/engine/git_integration/pr.rs',t);
console.log('pr ok');
