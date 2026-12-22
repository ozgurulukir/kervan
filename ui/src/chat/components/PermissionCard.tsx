import { Show } from "solid-js";
import { IconAlertTriangle, IconProjects } from "../../components/Icons";
import { psSummary } from "../toolCards";
import type { PermissionCardState } from "../types";
import type { PermissionDecision } from "../cardActions";

export interface PermissionCardProps {
  card: PermissionCardState;
  disabled?: boolean;
  onDecision?: (decision: PermissionDecision) => void;
}

export function PermissionCard(props: PermissionCardProps) {
  const card = () => props.card;
  const locked = () => props.disabled === true || card().decision !== undefined;
  return (
    <div
      class="permission-dialog"
      role="alert"
      aria-label={"Permission: " + card().toolName}
    >
      <div class="perm-title">
        <IconAlertTriangle size={14} class="kv-inline-icon" />{" "}
        {"Permission: " + card().toolName}
      </div>
      <Show when={card().targetPath}>
        <div class="perm-target">
          <IconProjects size={13} class="kv-inline-icon" />{" "}
          {card().targetPath + " (outside project dirs)"}
        </div>
      </Show>
      <div class="perm-summary">{psSummary(card().input)}</div>
      <Show
        when={card().decision === undefined}
        fallback={
          <div class="perm-decision">
            <IconAlertTriangle size={13} class="kv-inline-icon" />{" "}
            {card().toolName + ": " + card().decision}
          </div>
        }
      >
        <button
          type="button"
          class="allow"
          disabled={locked()}
          onClick={() => props.onDecision?.("allow")}
        >
          Allow
        </button>{" "}
        <button
          type="button"
          class="allow"
          disabled={locked()}
          onClick={() => props.onDecision?.("allow_always")}
        >
          Always
        </button>{" "}
        <button
          type="button"
          class="deny"
          disabled={locked()}
          onClick={() => props.onDecision?.("deny")}
        >
          Deny
        </button>
      </Show>
    </div>
  );
}
