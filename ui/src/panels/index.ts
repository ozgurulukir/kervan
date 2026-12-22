/**
 * Side panels public surface (#1239): SolidJS successors of the
 * legacy `gateways/web/public/{graphVisualizer,mailboxPanel,
 * projectsPanel,projectsTrust,diffPanel,livePanel,panels}.js`,
 * built only on the `Transport` seam. Since the #1239 cutover
 * `kervan-web` serves this bundle from `ui/dist` and the legacy
 * classic scripts are retired; `PanelHost` is the mounted shell.
 */
import "./panels.css";
export { DiffPanel } from "./DiffPanel";
export { GraphPanel } from "./GraphPanel";
export { GraphHead } from "./GraphHead";
export { GraphInspector } from "./GraphInspectorView";
export { GraphScrubber, type GraphScrubberProps } from "./GraphScrubber";
export {
  createGraphController,
  type GraphController,
  type GraphMode,
} from "./graphController";
export { LivePanel } from "./LivePanel";
export { MailboxPanel } from "./MailboxPanel";
export { MailboxHealthView } from "./MailboxHealthView";
export { MailboxList } from "./MailboxList";
export { MailboxReading, ProvenanceStrip } from "./MailboxReading";
export { McpPanel } from "./McpPanel";
export {
  ModelPanel,
  modelConfigOf,
  modelOptionsOf,
  CUSTOM_MODEL,
  type ModelPanelProps,
  type ModelConfigModel,
  type ModelOption,
} from "./ModelPanel";
export { PanelHost, type PanelHostProps, type PanelDiff } from "./PanelHost";
export { CronPanel, HistoryPanel, MemoryPanel, TasksPanel } from "./ListPanels";
export { ProjectNewWorkspace } from "./ProjectNewWorkspace";
export { ProjectsPanel, type ProjectsPanelProps } from "./ProjectsPanel";
export {
  panelRpcFor,
  sendMailbox,
  sendRpc,
  onRpcResult,
  onMailboxResult,
  onFrameType,
  type PanelRpc,
} from "./panelTransport";
export { copyText, downloadSvg, svgFileBase } from "./panelActions";
export {
  trustBadge,
  trustLabel,
  gateOffLine,
  GATE_OFF_LINE,
  type TrustBadgeModel,
  type TrustScope,
} from "./projectsTrust";
export {
  homeIsActive,
  newWorkspaceCommand,
  partitionProjects,
  projectRowModel,
  pruneCommand,
  pruneConfirmMessage,
  projectsOf,
  removeCommand,
  removeConfirmMessage,
  quoteArg,
  shortenPath,
  NEW_WORKSPACE_PATH_ERROR,
  NOT_CONNECTED_ERROR,
  type ProjectEntry,
  type ProjectRowModel,
  type ProjectsPartition,
} from "./projects";
export {
  diffFileSections,
  diffOpenIndex,
  diffSectionMeta,
  diffSummary,
  looksLikeDiff,
  type DiffLineKind,
  type DiffSection,
  type DiffSummary,
} from "./diff";
export {
  LIVE_POLL_MS,
  formatBytes,
  formatUsage,
  liveDataOf,
  liveSessionsOf,
  liveSummaryModel,
  sessionRowModel,
  sessionState,
  type LiveData,
  type LiveProcess,
  type LiveSession,
  type LiveSummaryModel,
  type SessionRowModel,
  type SessionState,
} from "./live";
export {
  MAILBOX_FOLDERS,
  MAILBOX_POLL_MS,
  mailboxDetailModel,
  mailboxRowModel,
  threadRowModel,
  type AttestationClass,
  type MailboxDetailModel,
  type MailboxFolder,
  type MailboxMessage,
  type MailboxProvenance,
  type MailboxRowModel,
  type ThreadRowModel,
} from "./mailbox";
export {
  attestationClass,
  fmtSecs,
  payloadText,
  provenanceModel,
  safeAliasText,
  type ProvenanceModel,
} from "./mailboxText";
export {
  JOURNAL_STAT_KEYS,
  journalStatModels,
  mailboxFoldersOf,
  mailboxHealthOf,
  peerHealthModel,
  shouldRetireSelection,
  SELECTION_RETIRED_TEXT,
  type JournalStatModel,
  type MailboxFolders,
  type MailboxHealth,
  type MailboxPeer,
  type PeerHealthModel,
} from "./mailboxHealth";
export {
  MCP_RELIST_MS,
  cronJobsOf,
  cronRowModel,
  historyCount,
  mcpRowModel,
  mcpServersOf,
  mcpStateColor,
  mcpRefreshStatus,
  memoriesOf,
  memoryRowModel,
  taskRowModel,
  taskStatusColor,
  tasksOf,
  type BackgroundTask,
  type CronJob,
  type CronRowModel,
  type McpRowModel,
  type McpRuntime,
  type McpServer,
  type MemoryEntry,
  type MemoryRowModel,
  type TaskRowModel,
  type TaskStatusTone,
} from "./panels";
export {
  escapeMermaidId,
  escapeMermaidLabel,
  escapeRegExp,
  exactTextMatch,
  nodeIdMatches,
  shortLabel,
} from "./mermaidEscape";
export {
  normalizeWhyToGraph,
  whyDataOf,
  type GraphEdge,
  type GraphNode,
  type GraphNodeKind,
  type NormalizedGraph,
  type WhyChainStep,
  type WhyData,
} from "./causalGraph";
export { generateCausalMermaid } from "./causalMermaid";
export { historyBounds, timestampForSeq } from "./graphHistory";
export {
  KNOWN_TEAM_STATUSES,
  applyTeamEvent,
  generateTeamMermaid,
  pickTeam,
  teamStatusOf,
  type TeamAgent,
  type TeamDef,
  type TeamEventEffect,
  type TeamStatuses,
} from "./teamGraph";
export {
  agentInspector,
  causalInspector,
  findInspectorHit,
  genericInspector,
  inspectorForHit,
  type InspectorHit,
  type InspectorModel,
  type InspectorRow,
} from "./graphInspector";
export {
  lazyMermaid,
  renderDiagramSvg,
  sanitizeDiagramSvg,
  vendorMermaidLoader,
  type MermaidLike,
  type MermaidLoader,
  type SvgSanitizer,
} from "./svgSanitize";
