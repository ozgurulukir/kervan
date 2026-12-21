/**
 * Panel export affordance (#1238, #316). One text-only button per
 * opted-in format; `getModel` is read at click time, so a live panel
 * always exports the window it is currently showing. CSV downloads the
 * BOM-prefixed file text; MD copies to the clipboard with a download
 * fallback. Nothing here talks to the gateway.
 */
import { For } from "solid-js";
import { copyText, downloadText } from "./download";
import {
  EXPORT_FORMATS,
  exportFilename,
  type ExportFormat,
} from "./exportGate";
import { csvText } from "./csv";
import { toMarkdown } from "./markdown";
import type { CellValue, ColumnDef } from "./types";

export interface ExportModel {
  columns: readonly ColumnDef[] | null | undefined;
  rows: readonly (readonly CellValue[])[] | null | undefined;
}

export function ExportBar(props: {
  panel: string;
  formats: readonly ExportFormat[];
  getModel: () => ExportModel;
}) {
  const onClick = (format: ExportFormat): void => {
    const m = props.getModel() ?? { columns: [], rows: [] };
    if (format === "csv") {
      downloadText(
        exportFilename(props.panel, "csv"),
        "text/csv;charset=utf-8",
        csvText(m.columns, m.rows),
      );
      return;
    }
    const md = toMarkdown(m.columns, m.rows);
    const result = copyText(md, () =>
      downloadText(
        exportFilename(props.panel, "md"),
        "text/markdown;charset=utf-8",
        md,
      ),
    );
    if (result && typeof result === "object") {
      result.catch(() => undefined);
    }
  };
  return (
    <div class="sui-export">
      <For each={[...props.formats]}>
        {(format) => {
          const csv = format === "csv";
          return (
            <button
              type="button"
              class="sui-export-btn"
              title={
                csv
                  ? "Download " +
                    props.panel +
                    " as CSV (client-side, no upload)"
                  : "Copy " +
                    props.panel +
                    " as a markdown table (downloads a .md file if the clipboard is unavailable)"
              }
              onClick={() => onClick(format)}
            >
              {csv ? "CSV" : "MD"}
            </button>
          );
        }}
      </For>
    </div>
  );
}

/** Formats in button order (re-exported for callers/tests). */
export { EXPORT_FORMATS };
