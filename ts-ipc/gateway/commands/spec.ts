import type { IpcClient } from "../../client.js";
import type {
  SpecListResult,
  SpecNewResult,
  SpecRunResult,
  SpecShowResult,
  SpecStatusResult,
  SpecSummaryPayload,
  SpecTaskProgress,
} from "../../protocol/payloads.js";
import type { ChannelFormatter } from "../formatters/index.js";

export type SpecRpcClient = Pick<IpcClient, "request">;

export function formatSpecListMarkdown(
  specs: SpecSummaryPayload[],
  fmt: ChannelFormatter,
): string {
  if (specs.length === 0) return "No specs found.";
  let out = `📋 ${fmt.bold("Specs")} (${specs.length})\n\n`;
  for (const s of specs) {
    // SpecSummary serializes feature_name/spec_type (snake_case unit
    // enums) — the old s.name/s.type reads rendered blank labels.
    out += `• ${fmt.bold(s.feature_name)}\n`;
    out += `  Workflow: ${s.workflow}\n`;
    out += `  Type: ${s.spec_type}\n`;
    if (s.task_progress) {
      out += `  Progress: ${s.task_progress.completed}/${s.task_progress.total} done (${s.task_progress.in_progress} in progress)\n`;
    }
    out += "\n";
  }
  return fmt.truncate(out.trimEnd());
}

export function formatSpecShowMarkdown(
  spec: SpecSummaryPayload,
  fmt: ChannelFormatter,
): string {
  let out = `📋 ${fmt.bold(`Spec: ${spec.feature_name}`)}\n\n`;
  out += `Workflow: ${spec.workflow}\n`;
  out += `Phase: ${spec.phase}\n`;
  if (spec.task_progress) {
    out += `Tasks: ${spec.task_progress.completed}/${spec.task_progress.total} completed\n`;
  }
  return fmt.truncate(out.trimEnd());
}

export function formatSpecStatusMarkdown(
  name: string,
  progress: SpecTaskProgress,
  fmt: ChannelFormatter,
): string {
  return (
    `📊 ${fmt.bold(`Spec Status: ${name}`)}\n\n` +
    `Total: ${progress.total}\n` +
    `✅ Completed: ${progress.completed}\n` +
    `🔄 In progress: ${progress.in_progress}`
  );
}

export function formatSpecRunMarkdown(
  result: SpecRunResult,
  fmt: ChannelFormatter,
): string {
  if (result.status === "all_complete") {
    return `🚀 ${fmt.bold("Spec Execution")}\n\n${result.message}`;
  }
  return `🚀 ${fmt.bold("Next Task")}\n\nTask ID: ${fmt.code(result.task_id)}${`\n\n${result.task_description}`}`;
}

export async function handleGatewaySpec(
  args: string,
  client: SpecRpcClient,
  fmt: ChannelFormatter,
  formatError: (prefix: string, detail: string) => string,
): Promise<string> {
  const parts = args.trim().split(/\s+/).filter(Boolean);
  const sub = parts[0]?.toLowerCase();

  switch (sub) {
    case "list": {
      const result = await client.request<SpecListResult>("specList");
      const specs = result?.specs ?? [];
      return formatSpecListMarkdown(specs, fmt);
    }
    case "new": {
      const name = parts[1];
      if (!name) {
        return formatError(
          "Missing argument",
          `Usage: ${fmt.code("/spec new <name> [design] [bugfix]")}`,
        );
      }
      const params: Record<string, string> = { feature_name: name };
      if (parts.slice(1).includes("design")) params.workflow = "design";
      if (parts.slice(1).includes("bugfix")) params.spec_type = "bugfix";
      const result = await client.request<SpecNewResult>("specNew", params);
      return `✅ ${fmt.bold("Spec Created")}\n\nName: ${result.feature_name}\nWorkflow: ${result.config?.workflow}\nPhase: ${result.config?.phase}`;
    }
    case "edit": {
      const name = parts[1];
      if (!name) {
        return formatError(
          "Missing argument",
          `Usage: ${fmt.code("/spec edit <name> [requirements|design|tasks]")}`,
        );
      }
      const phase = parts[2] || "requirements";
      const result = await client.request<{ content?: string }>("specEdit", {
        feature_name: name,
        phase,
      });
      const content = result?.content ?? "";
      return content.trim()
        ? fmt.truncate(content)
        : `No content for ${fmt.code(name)} (phase: ${phase}).`;
    }
    case "show": {
      const name = parts[1];
      if (!name) {
        return formatError(
          "Missing argument",
          `Usage: ${fmt.code("/spec show <name>")}`,
        );
      }
      const result = await client.request<SpecShowResult>("specShow", {
        feature_name: name,
      });
      return formatSpecShowMarkdown(result, fmt);
    }
    case "status": {
      const name = parts[1];
      if (!name) {
        return formatError(
          "Missing argument",
          `Usage: ${fmt.code("/spec status <name>")}`,
        );
      }
      const result = await client.request<SpecStatusResult>("specStatus", {
        feature_name: name,
      });
      return formatSpecStatusMarkdown(name, result, fmt);
    }
    case "run": {
      const name = parts[1];
      if (!name) {
        return formatError(
          "Missing argument",
          `Usage: ${fmt.code("/spec run <name> [task_id]")}`,
        );
      }
      const taskId = parts[2];
      const params: Record<string, string> = { feature_name: name };
      if (taskId) params.task_id = taskId;
      const result = await client.request<SpecRunResult>("specRun", params);
      return formatSpecRunMarkdown(result, fmt);
    }
    default:
      return (
        `📋 ${fmt.bold("Spec Commands")}\n\n` +
        `• ${fmt.code("/spec list")} — list all specs\n` +
        `• ${fmt.code("/spec new <name> [design] [bugfix]")} — create a new spec\n` +
        `• ${fmt.code("/spec show <name>")} — view spec summary\n` +
        `• ${fmt.code("/spec status <name>")} — task progress counts\n` +
        `• ${fmt.code("/spec run <name> [task_id]")} — show next pending task\n` +
        `• ${fmt.code("/spec edit <name> [phase]")} — view phase doc content`
      );
  }
}
