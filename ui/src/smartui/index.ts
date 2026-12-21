/**
 * SmartUI public surface (#1238): the SolidJS renderer plus the pure
 * helpers the vanilla `window.SmartUI` exposed (serializers, feed and
 * telemetry models, form contract, live store), now as typed modules.
 * Cutover to this renderer is tracked in #1239; until then the gateway
 * keeps serving `gateways/web/public/smartui.js`.
 */
export { SmartUI, SmartUINode, type SmartUIProps } from "./SmartUI";
export { SmartUIContext, type SmartUIContextValue } from "./context";
export { DatasetStore, type DataSnapshot } from "./live";
export { flatToTree, specRootNodes, cloneSpec, isFlatSpec } from "./normalize";
export { lookup, subst, substInline, substString } from "./subst";
export { safeHref, normalizeTone, isTone, TONES } from "./tones";
export { cellText, colLabel, csvField, csvText, toCsv, CSV_BOM } from "./csv";
export { mdCell, toMarkdown } from "./markdown";
export {
  EXPORT_FORMATS,
  exportFormats,
  exportFilename,
  type ExportFormat,
} from "./exportGate";
export { copyText, downloadText } from "./download";
export {
  FEED_PATH,
  FEED_POLL_MS,
  FEED_MAX_ROWS,
  FEED_SEARCH_DEBOUNCE_MS,
  FEED_KIND_OPTIONS,
  FEED_TONE_OPTIONS,
  feedKey,
  feedTone,
  feedTrustBadge,
  feedTime,
  feedSummary,
  mergeFeedRows,
  nodeBadge,
  wakeAge,
} from "./feed";
export {
  feedEmptyText,
  feedFilter,
  feedFilterActive,
  feedFilterState,
  feedKindMatch,
  feedMatch,
  feedPass,
  feedQuery,
  feedSig,
  feedToneMatch,
  feedView,
} from "./feedFilter";
export {
  REACTION_NS,
  REACTION_SET,
  feedStorage,
  loadReactions,
  reactionKey,
  reactionState,
  reactionValue,
  saveReactions,
  toggleReaction,
} from "./reactions";
export {
  TELEMETRY_MAX_ROWS,
  TELEMETRY_PATH,
  TELEMETRY_POLL_MS,
  teleCost,
  teleDuration,
  teleRow,
  teleTime,
  teleTrunc,
  telemetryBar,
  type TeleRow,
} from "./telemetry";
export { teleFixtureTotals, teleGroup, teleRunCount } from "./telemetryGroup";
export {
  TELE_EXPORT_COLUMNS,
  teleExportRow,
  teleExportRows,
  teleExportStatus,
  teleHiddenRow,
} from "./telemetryExport";
export {
  FORM_ACK_TIMEOUT_MS,
  formFeedbackNext,
  formSubmitPayload,
  type FormFeedbackState,
} from "./form";
export type {
  CellValue,
  ColumnDef,
  DataDecls,
  FeedEvent,
  FeedFilterState,
  FlatSpec,
  SpecNode,
  StorageLike,
  SubstContext,
  Tone,
} from "./types";
