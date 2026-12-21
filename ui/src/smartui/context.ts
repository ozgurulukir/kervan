/**
 * SmartUI host seams (#1238). The renderer talks to the outside world
 * only through this context: the `Transport` (data watches, form
 * submits), the shared `DatasetStore` built on it, and the host's
 * prompt-submit callback for action buttons (the composer seam differs
 * per surface, so it is injected, never hard-wired).
 */
import { createContext } from "solid-js";
import type { Transport } from "../transport/types";
import type { DatasetStore } from "./live";

export interface SmartUIContextValue {
  transport?: Transport;
  store?: DatasetStore;
  onActionPrompt?: (prompt: string) => void;
}

export const SmartUIContext = createContext<SmartUIContextValue>({});
