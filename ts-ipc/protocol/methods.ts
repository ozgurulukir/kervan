/** Strongly-typed IPC method mapping: every RPC name → its params and result. */

import type {
  CatalogCheckpointParams,
  CatalogCheckpointResult,
  CatalogListResult,
  CatalogQueryResult,
  ConfigShowResult,
  SpecEditResult,
  TeamAbortResult,
  CatalogEntry,
  CatalogFreshnessParams,
  CatalogGetParams,
  CatalogHistoryParams,
  CatalogHistoryResult,
  CatalogListParams,
  CatalogQueryParams,
  CatalogSubscribeParams,
  CatalogSubscribeResult,
  CatalogUnsubscribeResult,
  CatalogWatchParams,
  CatalogWatchResult,
  CatalogWhyParams,
  CatalogWhyResult,
  CompactResult,
  ConfigReloadResult,
  ConfigSetParams,
  ConfigSetResult,
  CronAddParams,
  CronParams,
  DocUploadParams,
  DocUploadResult,
  EvolutionExportParams,
  EvolutionExportResult,
  EvolutionCandidatesParams,
  EvolutionCandidatesResult,
  EvolutionRateParams,
  EvolutionRateResult,
  EvolutionStatsResult,
  ExportParams,
  ExportResult,
  HealthResult,
  FreshnessReport,
  GitBranchListResult,
  GitCommitParams,
  GitCommitResult,
  GitConflictCheckResult,
  GitDiffResult,
  GitPrListResult,
  GitStatusResult,
  InitializeParams,
  InitializeResult,
  ListPluginsResult,
  ListSkillsResult,
  ListToolsResult,
  MailboxDetailParams,
  MailboxDetailResult,
  MailboxHealthResult,
  MailboxListResult,
  MailboxThreadParams,
  MailboxThreadResult,
  MemoryAddParams,
  MemoryAddResult,
  MemoryArchiveListResult,
  MemoryArchiveResult,
  MemoryCleanupResult,
  MemoryClearResult,
  MemoryDeleteResult,
  MemoryListResult,
  MemoryProposalDecisionResult,
  MemoryProposalsResult,
  MemoryReloadResult,
  MemoryRestoreResult,
  MemoryStatsResult,
  ModelListResult,
  PermissionResponseParams,
  PermissionsInfoResult,
  PermissionStatusResult,
  ProjectsNewParams,
  ProjectsNewResult,
  ProjectsStatusParams,
  ProjectsStatusResult,
  ProjectsListResult,
  ProjectsSwitchParams,
  ProjectsSwitchResult,
  ProjectsUpdateDescParams,
  ProjectsUpdateDescResult,
  ProjectsRemoveParams,
  ProjectsRemoveResult,
  BackgroundTaskPayload,
  CronAddResult,
  CronListResult,
  SearchHistoryParams,
  SearchHistoryResult,
  SessionCostResult,
  SessionInfoResult,
  SessionsListResult,
  SessionTokensResult,
  SpecEditParams,
  SpecListResult,
  SpecNewParams,
  SpecNewResult,
  SpecParams,
  SpecRunParams,
  SpecRunResult,
  SpecShowResult,
  SpecStatusResult,
  SubmitMessageParams,
  SubmitMessageResult,
  TalkTailParams,
  TalkTailResult,
  TaskCreateParams,
  TaskCreateResult,
  TaskListResult,
  TaskStatusParams,
  TaskStopParams,
  TaskStopResult,
  TemplateExportResult,
  TemplateListResult,
  TrustAddParams,
  TrustListResult,
  TrustMutationResult,
  TrustRevokeParams,
  WakeAddParams,
  WakeAddResult,
  WakeListResult,
  WakeParams,
  WakeStatusResult,
  TeamActionAck,
  TeamInjectStateParams,
  TeamListItem,
  TeamParams,
  TeamResultsResult,
  TeamResumeParams,
  TeamStatusResult,
  TeamSpawnAndRunParams,
  TeamSpawnParams,
  TeamSpawnAndRunResult,
  UnifiedSearchParams,
  UnifiedSearchResult,
} from "./types.js";
import type { McpRefreshResult, McpServerList } from "../mcp.js";
import type { ToolHealthData } from "../toolHealth.js";
import type { MeshMethodMap } from "./mesh.js";
import type { TelemetryMethodMap } from "./telemetry.js";
export interface IpcMethodMap extends TelemetryMethodMap, MeshMethodMap {
  // ── Session & Core Lifecycle ──
  initialize: { params: InitializeParams; result: InitializeResult };
  submitMessage: { params: SubmitMessageParams; result: SubmitMessageResult };
  abort: { params: void; result: { aborted: boolean; [key: string]: unknown } };
  shutdown: { params: void; result: { ok: boolean; [key: string]: unknown } };
  updateSettings: {
    params: { settings: Record<string, unknown> };
    result: { ok: boolean; [key: string]: unknown };
  };
  permissionResponse: {
    params: PermissionResponseParams;
    result: { delivered: boolean; [key: string]: unknown };
  };
  compact: { params: void; result: CompactResult };
  clearSession: {
    params: void;
    result: { cleared: boolean; messages_removed: number };
  };
  switchModel: {
    params: { model: string; session_id?: string };
    result: { switched?: boolean; model: string; session_id?: string };
  };

  // ── Read-Only Discoveries ──
  listTools: { params: void; result: ListToolsResult };
  listMcpServers: { params: void; result: McpServerList };
  mcpRefresh: { params: { server?: string }; result: McpRefreshResult };
  listSkills: { params: void; result: ListSkillsResult };
  listPlugins: { params: void; result: ListPluginsResult };
  toolHealth: { params: void; result: ToolHealthData };

  // ── Git Integration ──
  gitStatus: { params: void; result: GitStatusResult };
  gitDiff: { params: void; result: GitDiffResult };
  gitCommit: { params: GitCommitParams; result: GitCommitResult };
  gitPrCreate: {
    params: { title: string; body: string; base: string; head: string };
    result: unknown;
  };
  gitPrList: { params: void; result: GitPrListResult };
  gitBranchList: { params: void; result: GitBranchListResult };
  gitConflictCheck: { params: void; result: GitConflictCheckResult };

  // ── Task Management ──
  taskCreate: { params: TaskCreateParams; result: TaskCreateResult };
  taskList: { params: void; result: TaskListResult };
  taskStatus: { params: TaskStatusParams; result: BackgroundTaskPayload };
  taskStop: { params: TaskStopParams; result: TaskStopResult };

  // ── Long-Term Memory ──
  memoryList: { params: void; result: MemoryListResult };
  memoryAdd: { params: MemoryAddParams; result: MemoryAddResult };
  memoryDelete: { params: { id: string }; result: MemoryDeleteResult };
  memoryClear: { params: void; result: MemoryClearResult };
  memoryStats: { params: void; result: MemoryStatsResult };
  memoryReload: { params: void; result: MemoryReloadResult };
  memoryArchive: { params: { id: string }; result: MemoryArchiveResult };
  memoryRestore: { params: { id: string }; result: MemoryRestoreResult };
  memoryArchiveList: { params: void; result: MemoryArchiveListResult };
  memoryCleanup: { params: void; result: MemoryCleanupResult };
  memoryProposals: { params: void; result: MemoryProposalsResult };
  memoryProposalsApprove: {
    params: { id: string };
    result: MemoryProposalDecisionResult;
  };
  memoryProposalsReject: {
    params: { id: string };
    result: MemoryProposalDecisionResult;
  };

  // ── Cron & Automation ──
  cronAdd: { params: CronAddParams; result: CronAddResult };
  cronRemove: { params: CronParams; result: { removed: boolean } };
  cronToggle: { params: CronParams; result: { enabled: boolean } };
  cronList: { params: void; result: CronListResult };

  // ── Event-Driven Wake-ups ──
  wakeAdd: { params: WakeAddParams; result: WakeAddResult };
  wakeRemove: { params: WakeParams; result: { removed: boolean } };
  wakeToggle: { params: WakeParams; result: { enabled: boolean } };
  wakeList: { params: void; result: WakeListResult };
  wakeStatus: { params: void; result: WakeStatusResult };

  // ── Projects ──
  projectsList: { params: void; result: ProjectsListResult };
  projectsSwitch: {
    params: ProjectsSwitchParams;
    result: ProjectsSwitchResult;
  };
  projectsNew: { params: ProjectsNewParams; result: ProjectsNewResult };
  projectsUpdateDesc: {
    params: ProjectsUpdateDescParams;
    result: ProjectsUpdateDescResult;
  };
  projectsRemove: {
    params: ProjectsRemoveParams;
    result: ProjectsRemoveResult;
  };
  projectsStatus: {
    params: ProjectsStatusParams;
    result: ProjectsStatusResult;
  };

  // ── Chat History & Search ──
  talkTail: { params: TalkTailParams; result: TalkTailResult };
  searchHistory: { params: SearchHistoryParams; result: SearchHistoryResult };
  docUpload: { params: DocUploadParams; result: DocUploadResult };
  export: { params: ExportParams; result: ExportResult };
  // ── Spec Workflow ──
  specNew: { params: SpecNewParams; result: SpecNewResult };
  specList: { params: void; result: SpecListResult };
  specShow: { params: SpecParams; result: SpecShowResult };
  specStatus: { params: SpecParams; result: SpecStatusResult };
  specRun: { params: SpecRunParams; result: SpecRunResult };
  specEdit: { params: SpecEditParams; result: SpecEditResult };
  // ── Team Collaboration ──
  teamSpawn: { params: TeamSpawnParams; result: unknown };
  teamList: { params: void; result: { teams: TeamListItem[]; count: number } };
  teamStatus: { params: TeamParams; result: TeamStatusResult };
  teamResults: { params: TeamParams; result: TeamResultsResult };
  teamAbort: { params: TeamParams; result: TeamAbortResult };
  teamExecute: { params: TeamParams; result: unknown };
  teamSpawnAndRun: {
    params: TeamSpawnAndRunParams;
    result: TeamSpawnAndRunResult;
  };
  teamPause: { params: TeamParams; result: TeamActionAck };
  teamResume: { params: TeamResumeParams; result: TeamActionAck };
  teamInjectState: { params: TeamInjectStateParams; result: unknown };
  teamSubscribe: { params: TeamParams; result: unknown };
  // ── Prompt & Flow Templates ──
  templateList: { params: void; result: TemplateListResult };
  templateCreate: { params: { json: string }; result: unknown };
  templateDelete: { params: { name: string }; result: unknown };
  templateExport: { params: { name: string }; result: TemplateExportResult };
  templateImport: { params: { url: string }; result: unknown };

  // ── Model & Routing ──
  modelList: { params: void; result: ModelListResult };
  modelRoute: { params: { task: string }; result: unknown };
  modelBudget: { params: void; result: unknown };

  // ── Permission Gate & Rules ──
  permissionStatus: { params: void; result: PermissionStatusResult };
  permissionGrant: {
    params: {
      tool: string;
      action: string;
      target: string;
      permanent: boolean;
    };
    result: unknown;
  };
  permissionRevoke: {
    params: { tool: string; action: string; target: string };
    result: unknown;
  };
  "permissions.info": { params: void; result: PermissionsInfoResult };
  "permissions.addRule": {
    params: { category: string; tool_name: string; rule_content?: string };
    result: unknown;
  };
  "permissions.removeRule": {
    params: { category: string; tool_name: string; rule_content?: string };
    result: unknown;
  };
  "permissions.setMode": { params: { mode: string }; result: unknown };
  "permissions.setAutoAllow": {
    params: { channel: string; enabled: boolean };
    result: unknown;
  };
  "permissions.setAskTimeout": { params: { seconds: number }; result: unknown };
  "permissions.setPersistGrants": {
    params: { enabled: boolean };
    result: unknown;
  };

  // ── Workspace Trust (Phase 2) ──
  "trust.list": { params: void; result: TrustListResult };
  "trust.add": { params: TrustAddParams; result: TrustMutationResult };
  "trust.revoke": { params: TrustRevokeParams; result: TrustMutationResult };

  "evolution.rateTrajectory": {
    params: EvolutionRateParams;
    result: EvolutionRateResult;
  };
  "evolution.candidates": {
    params: EvolutionCandidatesParams;
    result: EvolutionCandidatesResult;
  };
  "evolution.stats": { params: void; result: EvolutionStatsResult };
  "evolution.export": {
    params: EvolutionExportParams;
    result: EvolutionExportResult;
  };

  // ── Session Metrics & Config ──
  "session.tokens": { params: void; result: SessionTokensResult };
  "session.cost": { params: void; result: SessionCostResult };
  "session.info": { params: void; result: SessionInfoResult };
  sessionsList: { params: void; result: SessionsListResult };
  health: { params: void; result: HealthResult };
  "config.model": {
    params: void;
    result: { model: string; [key: string]: unknown };
  };
  "config.show": { params: void; result: ConfigShowResult };
  "config.reload": { params: void; result: ConfigReloadResult };
  "config.set": { params: ConfigSetParams; result: ConfigSetResult };

  // ── Central Catalog & Freshness ──
  catalogList: { params: CatalogListParams; result: CatalogListResult };
  catalogGet: { params: CatalogGetParams; result: CatalogEntry };
  catalogQuery: { params: CatalogQueryParams; result: CatalogQueryResult };
  catalogFreshness: { params: CatalogFreshnessParams; result: FreshnessReport };
  catalogWatch: { params: CatalogWatchParams; result: CatalogWatchResult };
  catalogCheckpoint: {
    params: CatalogCheckpointParams;
    result: CatalogCheckpointResult;
  };
  catalogHistory: {
    params: CatalogHistoryParams;
    result: CatalogHistoryResult;
  };
  catalogWhy: {
    params: CatalogWhyParams;
    result: CatalogWhyResult;
  };
  catalogFleetStatus: {
    params: void;
    result: Record<string, unknown>;
  };
  catalogSubscribe: {
    params: CatalogSubscribeParams;
    result: CatalogSubscribeResult;
  };
  catalogUnsubscribe: {
    params: void;
    result: CatalogUnsubscribeResult;
  };
  unifiedSearch: {
    params: UnifiedSearchParams;
    result: UnifiedSearchResult;
  };

  // ── Agent mailbox oversight (issue #136, read-only) ──
  mailboxList: {
    params: void;
    result: MailboxListResult;
  };
  mailboxDetail: {
    params: MailboxDetailParams;
    result: MailboxDetailResult;
  };
  mailboxThread: {
    params: MailboxThreadParams;
    result: MailboxThreadResult;
  };
  mailboxHealth: {
    params: void;
    result: MailboxHealthResult;
  };
}

export type IpcMethodName = keyof IpcMethodMap;
