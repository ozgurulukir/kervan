import type { IpcClient } from "../../client.js";
import type {
  CatalogEntry,
  CatalogHistoryResult,
  CatalogWhyResult,
  FreshnessReport,
} from "../../protocol/payloads.js";
import type { ChannelFormatter } from "../formatters/index.js";

export type CatalogRpcClient = Pick<IpcClient, "request">;

export async function handleGatewayCatalogStatus(
  target: string,
  client: CatalogRpcClient,
  fmt: ChannelFormatter,
  formatError: (prefix: string, detail: string) => string,
): Promise<string> {
  try {
    const report = await client.request<FreshnessReport>("catalogFreshness", {
      urn_or_path: target,
    });
    const statusStr =
      typeof report.status === "object" ? report.status.status : report.status;
    const icon =
      statusStr === "fresh"
        ? "🟢"
        : statusStr === "expired"
          ? "🟡"
          : statusStr === "missing"
            ? "⚪"
            : "🔴";
    let out = `${icon} ${fmt.bold("Catalog Freshness")}: ${fmt.code(target)}\n\n`;
    out += `• Status: ${fmt.bold(String(statusStr).toUpperCase())}\n`;
    if (report.message) out += `• Details: ${report.message}\n`;
    if (report.checked_at) out += `• Checked: ${report.checked_at}\n`;
    return out;
  } catch (err: any) {
    return formatError("Freshness check failed", err?.message || String(err));
  }
}

export async function handleGatewayCatalogInspect(
  target: string,
  client: CatalogRpcClient,
  fmt: ChannelFormatter,
  formatError: (prefix: string, detail: string) => string,
): Promise<string> {
  try {
    const entry = await client.request<CatalogEntry>("catalogGet", {
      urn_or_path: target,
    });
    let out = `📋 ${fmt.bold("Catalog Entry")}: ${entry.name}\n\n`;
    out += `• URN: ${fmt.code(entry.urn)}\n`;
    out += `• Category: ${entry.category}\n`;
    out += `• Path: ${entry.relative_path}\n`;
    out += `• Size: ${entry.size_bytes} bytes\n`;
    if (entry.provenance?.project_slug) {
      out += `• Project: ${entry.provenance.project_slug}\n`;
    }
    if (entry.provenance?.generator_model) {
      out += `• Model: ${entry.provenance.generator_model}\n`;
    }
    return out;
  } catch (err: any) {
    return formatError("Catalog inspect failed", err?.message || String(err));
  }
}

export async function handleGatewayCatalogHistory(
  target: string,
  at: string | undefined,
  client: CatalogRpcClient,
  fmt: ChannelFormatter,
  formatError: (prefix: string, detail: string) => string,
): Promise<string> {
  try {
    const result = await client.request<CatalogHistoryResult>(
      "catalogHistory",
      {
        urn_or_path: target,
        at,
        limit: 25,
      },
    );

    if (!result.events || result.events.length === 0) {
      return `📜 No historical events recorded for ${fmt.code(target)}.`;
    }

    let out = `📜 ${fmt.bold("Catalog History")}: ${fmt.code(result.urn)} (${result.count} events)\n\n`;
    for (const ev of result.events) {
      out += `• ${fmt.bold(`[seq ${ev.seq}]`)} ${ev.event_type} (${ev.recorded_at})\n`;
      out += `  ${ev.summary}`;
      if (ev.causation_id) {
        out += ` [cause: ${ev.causation_id}]`;
      }
      out += "\n";
    }
    return fmt.truncate(out.trimEnd());
  } catch (err: any) {
    return formatError("Catalog history failed", err?.message || String(err));
  }
}

export async function handleGatewayCatalogWhy(
  target: string,
  at: string | undefined,
  client: CatalogRpcClient,
  fmt: ChannelFormatter,
  formatError: (prefix: string, detail: string) => string,
): Promise<string> {
  try {
    const result = await client.request<CatalogWhyResult>("catalogWhy", {
      urn_or_path: target,
      at,
    });

    const icon = result.is_stale ? "🔴" : "🟢";
    const statusText = result.is_stale ? "STALE" : "FRESH";
    let out = `${icon} ${fmt.bold("Causality & Staleness Explanation")}: ${fmt.code(result.target_urn)}\n\n`;
    out += `• Status: ${fmt.bold(statusText)}\n`;

    if (result.root_cause) {
      let rootDetails = result.root_cause;
      if (result.root_seq != null) {
        rootDetails += ` (at seq ${result.root_seq})`;
      }
      if (result.root_causation_id) {
        rootDetails += ` [causation: ${result.root_causation_id}]`;
      }
      out += `• Root Cause: ${rootDetails}\n`;
    }

    if (result.chain && result.chain.length > 0) {
      out += `• Causal Invalidation Chain:\n`;
      for (const step of result.chain) {
        const seqTag = step.seq != null ? `[seq ${step.seq}] ` : "";
        out += `  ↳ ${seqTag}${step.relation} -> ${fmt.code(step.node)}: ${step.description}`;
        if (step.causation_id) {
          out += ` (cause: ${step.causation_id})`;
        }
        out += "\n";
      }
    }

    if (result.notes && result.notes.length > 0) {
      for (const note of result.notes) {
        out += `• Note: ${note}\n`;
      }
    }

    return fmt.truncate(out.trimEnd());
  } catch (err: any) {
    return formatError(
      "Causality analysis failed",
      err?.message || String(err),
    );
  }
}
