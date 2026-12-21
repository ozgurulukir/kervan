/**
 * Table (#1238, #316). Renders columns/rows as text-node cells (toned
 * cells become badge spans); the opt-in export bar reads the spec model
 * at click time — what an operator downloads is exactly what the table
 * shows. Without `"export": true` the table renders alone, as before.
 */
import { For, Show } from "solid-js";
import { ExportBar } from "./ExportBar";
import { arr, field } from "./fields";
import { exportFormats } from "./exportGate";
import { isTone, normalizeTone } from "./tones";
import type { CellValue, ColumnDef, SpecNode } from "./types";

function columnLabel(c: unknown): string {
  if (c && typeof c === "object") {
    const rec = c as Record<string, unknown>;
    return rec.label == null ? "" : String(rec.label);
  }
  return c == null ? "" : String(c);
}

function columnStyle(c: unknown): {
  width?: string;
  "text-align"?: "right" | "center";
} {
  const style: { width?: string; "text-align"?: "right" | "center" } = {};
  if (!c || typeof c !== "object") return style;
  const rec = c as Record<string, unknown>;
  if (rec.width != null) {
    style.width =
      typeof rec.width === "number" ? rec.width + "%" : String(rec.width);
  }
  if (rec.align === "right" || rec.align === "center") {
    style["text-align"] = rec.align;
  }
  return style;
}

function Cell(props: { cell: unknown; align?: unknown }) {
  const o =
    props.cell && typeof props.cell === "object" && !Array.isArray(props.cell)
      ? (props.cell as { text?: unknown; tone?: unknown })
      : { text: props.cell };
  const alignStyle =
    props.align === "right" || props.align === "center"
      ? { "text-align": String(props.align) as "right" | "center" }
      : undefined;
  return (
    <td style={alignStyle}>
      <Show
        when={isTone(o.tone)}
        fallback={<>{o.text == null ? "" : String(o.text)}</>}
      >
        <span class={"sui-badge sui-tone-" + normalizeTone(o.tone, "info")}>
          {o.text == null ? "" : String(o.text)}
        </span>
      </Show>
    </td>
  );
}

export function Table(props: { node: SpecNode }) {
  const columns = (): ColumnDef[] =>
    arr(field(props.node, "columns")) as ColumnDef[];
  const rows = (): CellValue[][] =>
    arr(field(props.node, "rows")) as CellValue[][];
  const formats = (): ReturnType<typeof exportFormats> =>
    exportFormats(props.node);
  return (
    <div class="sui-table-wrap">
      <Show when={formats().length}>
        <ExportBar
          panel="table"
          formats={formats()}
          getModel={() => ({ columns: columns(), rows: rows() })}
        />
      </Show>
      <table class="sui-table">
        <thead>
          <tr>
            <For each={columns()}>
              {(c) => <th style={columnStyle(c)}>{columnLabel(c)}</th>}
            </For>
          </tr>
        </thead>
        <tbody>
          <For each={rows()}>
            {(r) => (
              <tr>
                <For each={arr(r)}>
                  {(cell, i) => {
                    const col = columns()[i()];
                    const align =
                      col && typeof col === "object"
                        ? (col as { align?: unknown }).align
                        : undefined;
                    return <Cell cell={cell} align={align} />;
                  }}
                </For>
              </tr>
            )}
          </For>
        </tbody>
      </table>
    </div>
  );
}
