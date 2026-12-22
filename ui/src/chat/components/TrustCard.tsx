import { Show } from "solid-js";
import { IconProjects, IconShield } from "../../components/Icons";
import type { TrustCardState } from "../types";
import type { TrustChoice } from "../cardActions";

export interface TrustCardProps {
  card: TrustCardState;
  disabled?: boolean;
  onDecision?: (choice: TrustChoice) => void;
}

export function TrustCard(props: TrustCardProps) {
  const card = () => props.card;
  const locked = () => props.disabled === true || card().decided !== undefined;
  const sha = () => card().sha256.slice(0, 12);
  return (
    <div
      class="permission-dialog trust-dialog"
      role="alert"
      aria-label="Workspace trust required"
      data-ws-key={card().key}
    >
      <div class="perm-title">
        <IconShield size={14} class="kv-inline-icon" />{" "}
        {"Workspace trust required"}
      </div>
      <div class="trust-desc">
        Kervan can read and write files in this folder, run commands, access the
        network, and start agent teams.
      </div>
      <div class="trust-path">
        <IconProjects size={13} class="kv-inline-icon" />{" "}
        <code>{card().canonicalPath || card().cwd || ""}</code>
      </div>
      <Show when={sha()}>
        <div class="trust-sha">{"sha256: " + sha() + "\u2026"}</div>
      </Show>
      <Show
        when={card().decided === undefined}
        fallback={
          <div class="trust-decision">
            <IconShield size={13} class="kv-inline-icon" />{" "}
            {"Workspace trust: " + card().decided + " sent\u2026"}
          </div>
        }
      >
        <button
          type="button"
          class="allow"
          disabled={locked()}
          onClick={() => props.onDecision?.("full")}
        >
          Trust this workspace
        </button>{" "}
        <button
          type="button"
          class="allow"
          disabled={locked()}
          onClick={() => props.onDecision?.("read-only")}
        >
          Read-only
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
