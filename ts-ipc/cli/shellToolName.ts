/** The shell tool has one canonical name but keeps its historical aliases. */
const SHELL_TOOL_NAMES = new Set(["shell", "bash", "sh", "pwsh"]);

export function isShellToolName(toolName: string | undefined): boolean {
  return (
    typeof toolName === "string" &&
    SHELL_TOOL_NAMES.has(toolName.trim().toLowerCase())
  );
}
