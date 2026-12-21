/** Public surface of the migrated SolidJS chat shell (#1237). */
export { createChatController, type ChatController } from "./controller";
export type { ChatControllerOptions } from "./controllerRuntime";
export type { SubmitOptions } from "./messageController";
export { ChatShell, type ChatShellProps } from "./components/ChatShell";
export { panelRpc } from "./panelRpc";
export { BlockView, type BlockViewProps } from "./components/BlockView";
export { Composer, type ComposerProps } from "./components/Composer";
export { Transcript, type TranscriptProps } from "./components/Transcript";
export {
  TranscriptRow,
  type TranscriptRowProps,
} from "./components/TranscriptRow";
export { ToolCard, type ToolCardProps } from "./components/ToolCard";
export {
  PermissionCard,
  type PermissionCardProps,
} from "./components/PermissionCard";
export { TrustCard, type TrustCardProps } from "./components/TrustCard";
export {
  AttachmentBar,
  type AttachmentBarProps,
} from "./components/AttachmentBar";
export { SlashMenu, type SlashMenuProps } from "./components/SlashMenu";
export { StatusBar, type StatusBarProps } from "./components/StatusBar";
export { TabBar, type TabBarProps } from "./components/TabBar";
export type * from "./types";
