/**
 * Mesh mailbox oversight model (#1239, successor of `mailboxPanel.js`
 * #770/#1011/#186).
 *
 * Requests go out as `{action:"mailbox", method}` frames
 * (`mailbox.list` / `mailbox.thread` / `mailbox.health`); replies
 * arrive as `mailboxResult` frames. Everything here is a pure model
 * over those payloads — the Solid components render text nodes.
 */
import { displayOf, textOf } from "./model";
import {
  fmtSecs,
  payloadText,
  provenanceModel,
  type ProvenanceModel,
} from "./mailboxText";

export interface MailboxProvenance {
  peer?: unknown;
  alias?: unknown;
  tier?: unknown;
  attestation?: unknown;
}

export interface MailboxMessage {
  messageId?: unknown;
  from?: unknown;
  to?: unknown;
  type?: unknown;
  createdAt?: unknown;
  expiresAt?: unknown;
  queuedPeer?: unknown;
  refArtifactUrn?: unknown;
  refArtifactHash?: unknown;
  correlationId?: unknown;
  payload?: unknown;
  provenance?: MailboxProvenance;
}

export type AttestationClass =
  "verified" | "invalid" | "unknown_peer" | "missing";

export const MAILBOX_POLL_MS = 10000;
export const MAILBOX_FOLDERS = ["inbox", "queued", "health"] as const;
export type MailboxFolder = (typeof MAILBOX_FOLDERS)[number];

export interface MailboxRowModel {
  id: string;
  from: string;
  to: string;
  attestation: string;
  attestationCls: AttestationClass;
  createdAt: string;
  type: string;
  /** `via <peer>` for the queued folder, else empty. */
  via: string;
}

export function mailboxRowModel(
  message: MailboxMessage,
  folder: string,
): MailboxRowModel {
  const prov = provenanceModel(message);
  return {
    id: textOf(message.messageId),
    from: textOf(message.from, "?"),
    to: textOf(message.to, "?"),
    attestation: prov.attestation,
    attestationCls: prov.attestationCls,
    createdAt: fmtSecs(message.createdAt),
    type: textOf(message.type, "\u2014"),
    via:
      folder === "queued" && message.queuedPeer
        ? "via " + displayOf(message.queuedPeer)
        : "",
  };
}

export interface MailboxDetailModel {
  provenance: ProvenanceModel;
  from: string;
  to: string;
  type: string;
  createdAt: string;
  expiresAt: string;
  queuedVia: string;
  artifact: string;
  correlationId: string;
  payload: string;
}

export function mailboxDetailModel(
  message: MailboxMessage,
): MailboxDetailModel {
  return {
    provenance: provenanceModel(message),
    from: textOf(message.from),
    to: textOf(message.to),
    type: textOf(message.type),
    createdAt: fmtSecs(message.createdAt),
    expiresAt: fmtSecs(message.expiresAt),
    queuedVia: message.queuedPeer ? displayOf(message.queuedPeer) : "",
    artifact: message.refArtifactUrn
      ? displayOf(message.refArtifactUrn) +
        (message.refArtifactHash
          ? " \u00B7 hash: " + displayOf(message.refArtifactHash)
          : "")
      : "",
    correlationId: textOf(message.correlationId),
    payload: payloadText(message),
  };
}

/**
 * Thread rows (#770): the message open in the detail pane already
 * renders its payload below the thread box, so its thread row shows
 * the summary only — every other row keeps its full payload.
 */
export interface ThreadRowModel {
  provenance: ProvenanceModel;
  from: string;
  to: string;
  createdAt: string;
  type: string;
  payload: string | null;
}

export function threadRowModel(
  message: MailboxMessage,
  selectedId: string | null,
): ThreadRowModel {
  const isOpenInDetail =
    typeof message.messageId === "string" &&
    message.messageId !== "" &&
    message.messageId === selectedId;
  return {
    provenance: provenanceModel(message),
    from: textOf(message.from),
    to: textOf(message.to),
    createdAt: fmtSecs(message.createdAt),
    type: textOf(message.type),
    payload: isOpenInDetail ? null : payloadText(message),
  };
}
