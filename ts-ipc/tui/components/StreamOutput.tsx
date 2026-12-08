import React from "react";
import { Text, Box } from "ink";
import { colors, zen } from "../theme.js";
import { ToolProgress } from "../types.js";
import { sanitizeTerminalText } from "../sanitize.js";
import { renderTuiText } from "../renderText.js";

interface StreamOutputProps {
  content: string;
  thinking?: string;
  tools?: ToolProgress[];
}

const ToolIndicator: React.FC<{ tool: ToolProgress }> = ({ tool }) => {
  const statusIcon =
    tool.status === "running"
      ? "◐"
      : tool.status === "error"
        ? zen.cross
        : zen.check;

  const statusColor =
    tool.status === "running"
      ? colors.status.warning
      : tool.status === "error"
        ? colors.status.error
        : colors.status.success;

  return (
    <Box marginX={1}>
      <Text color={statusColor}>
        {statusIcon} {sanitizeTerminalText(tool.name)}
      </Text>
    </Box>
  );
};

export const StreamOutput: React.FC<StreamOutputProps> = ({
  content,
  thinking,
  tools = [],
}) => {
  const rendered = renderTuiText(content);
  const renderedThinking = thinking ? renderTuiText(thinking) : "";
  return (
    <Box flexDirection="column" marginY={1}>
      {/* Thinking block */}
      {renderedThinking.trim() && (
        <Box borderStyle="round" borderColor={colors.thinking} paddingX={1}>
          <Text color={colors.thinking} dimColor>
            {zen.arrow} Thinking: {renderedThinking.slice(-200)}
            {renderedThinking.length > 200 ? "..." : ""}
          </Text>
        </Box>
      )}

      {/* Tool indicators */}
      {tools.length > 0 && (
        <Box flexDirection="column">
          {tools.map((tool, idx) => (
            <ToolIndicator key={idx} tool={tool} />
          ))}
        </Box>
      )}

      {/* Streamed content */}
      {rendered.trim() && (
        <Box flexDirection="column">
          <Text color={colors.role.assistant}>Kervan {zen.separator}</Text>
          <Box paddingX={1}>
            <Text color={colors.text.primary}>{rendered}</Text>
          </Box>
        </Box>
      )}
    </Box>
  );
};

export default StreamOutput;
