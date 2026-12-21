/**
 * Graph & DAG panel controller (#1239): owns every signal and wire
 * subscription behind `GraphPanel.tsx` so the component stays a
 * thin layout. Causal `catalogWhy`/`catalogHistory` replies, the
 * `teamList` pick, live `teamEvent` status folds, and debounced
 * scrub dispatches all land here; rendering goes through the lazy,
 * fail-closed `renderDiagramSvg` seam. Dispose releases every
 * subscription and timer (the component calls it from `onCleanup`).
 */
import { createMemo, createSignal, type Accessor, type Setter } from "solid-js";
import type { Transport } from "../transport/types";
import {
  normalizeWhyToGraph,
  whyDataOf,
  type GraphNode,
  type WhyData,
} from "./causalGraph";
import { generateCausalMermaid } from "./causalMermaid";
import { historyBounds, timestampForSeq } from "./graphHistory";
import {
  findInspectorHit,
  inspectorForHit,
  type InspectorModel,
} from "./graphInspector";
import { copyText, downloadSvg, svgFileBase } from "./panelActions";
import { onFrameType, onRpcResult, sendRpc } from "./panelTransport";
import {
  renderDiagramSvg,
  type MermaidLoader,
  type SvgSanitizer,
} from "./svgSanitize";
import {
  applyTeamEvent,
  generateTeamMermaid,
  pickTeam,
  type TeamDef,
  type TeamStatuses,
} from "./teamGraph";

export type GraphMode = "causal" | "team";

export interface GraphController {
  mode: Accessor<GraphMode>;
  urnInput: Accessor<string>;
  setUrnInput: Setter<string>;
  urn: Accessor<string>;
  teamBadge: Accessor<{ text: string; active: boolean }>;
  minSeq: Accessor<number>;
  maxSeq: Accessor<number>;
  currentSeq: Accessor<number | null>;
  scrubTimestamp: Accessor<string>;
  mermaidCode: Accessor<string>;
  svgHtml: Accessor<string | null>;
  errorText: Accessor<string | null>;
  emptyText: Accessor<string | null>;
  inspector: Accessor<InspectorModel | null>;
  setInspector: Setter<InspectorModel | null>;
  copied: Accessor<boolean>;
  fullWidth: Accessor<boolean>;
  setFullWidth: Setter<boolean>;
  fetchCausal: (value: string, atSeq?: number) => void;
  dispatchScrub: (seq: number) => void;
  switchMode: (next: GraphMode) => void;
  renderDiagram: (code: string) => Promise<void>;
  onOutputClick: (event: MouseEvent) => void;
  exportSvg: (outputEl: HTMLElement | undefined) => void;
  copyMermaid: () => void;
  dispose: () => void;
}

export function createGraphController(
  transport: Transport,
  loader: MermaidLoader,
  sanitizer?: SvgSanitizer | null,
): GraphController {
  const [mode, setMode] = createSignal<GraphMode>("causal");
  const [urnInput, setUrnInput] = createSignal("");
  const [urn, setUrn] = createSignal("");
  const [whyData, setWhyData] = createSignal<WhyData | null>(null);
  const [graphNodes, setGraphNodes] = createSignal<GraphNode[]>([]);
  const [teamDef, setTeamDef] = createSignal<TeamDef | null>(null);
  const [teamStatuses, setTeamStatuses] = createSignal<TeamStatuses>({});
  const [teamBadge, setTeamBadge] = createSignal({ text: "", active: false });
  const [historyEvents, setHistoryEvents] = createSignal<
    Array<Record<string, unknown>>
  >([]);
  const [minSeq, setMinSeq] = createSignal(1);
  const [maxSeq, setMaxSeq] = createSignal(1);
  const [currentSeq, setCurrentSeq] = createSignal<number | null>(null);
  const [mermaidCode, setMermaidCode] = createSignal("");
  const [svgHtml, setSvgHtml] = createSignal<string | null>(null);
  const [errorText, setErrorText] = createSignal<string | null>(null);
  const [emptyText, setEmptyText] = createSignal<string | null>(null);
  const [inspector, setInspector] = createSignal<InspectorModel | null>(null);
  const [copied, setCopied] = createSignal(false);
  const [fullWidth, setFullWidth] = createSignal(false);
  let scrubTimer: unknown = null;
  let copyTimer: unknown = null;
  let renderToken = 0;

  const renderDiagram = async (code: string): Promise<void> => {
    const token = ++renderToken;
    setMermaidCode(code);
    setErrorText(null);
    setEmptyText(null);
    try {
      const svg = await renderDiagramSvg(code, loader, sanitizer);
      if (token !== renderToken) return;
      if (!svg) {
        setSvgHtml(null);
        setErrorText("Diagram sanitizer unavailable \u2014 showing source.");
      } else {
        setSvgHtml(svg);
      }
    } catch (err) {
      if (token !== renderToken) return;
      setSvgHtml(null);
      setErrorText(
        "Render error: " + (err instanceof Error ? err.message : String(err)),
      );
    }
  };

  const fetchCausal = (value: string, atSeq?: number): void => {
    setUrn(value);
    if (atSeq === undefined) {
      setCurrentSeq(null);
      sendRpc(transport, "catalogWhy", { urn_or_path: value });
      sendRpc(transport, "catalogHistory", { urn_or_path: value, limit: 100 });
    } else {
      sendRpc(transport, "catalogWhy", {
        urn_or_path: value,
        at: String(atSeq),
      });
    }
  };

  const dispatchScrub = (seq: number): void => {
    setCurrentSeq(seq);
    if (scrubTimer != null)
      clearTimeout(scrubTimer as ReturnType<typeof setTimeout>);
    scrubTimer = setTimeout(() => {
      scrubTimer = null;
      if (urn()) fetchCausal(urn(), seq);
    }, 150);
  };

  const offs = [
    onRpcResult(transport, "catalogWhy", (data) => {
      const why = whyDataOf(data);
      if (!why) return;
      setWhyData(why);
      setGraphNodes(normalizeWhyToGraph(why).nodes);
      void renderDiagram(generateCausalMermaid(why));
    }),
    onRpcResult(transport, "catalogHistory", (data) => {
      const bounds = historyBounds(data);
      if (!bounds) return;
      setHistoryEvents(bounds.events);
      setMinSeq(bounds.minSeq);
      setMaxSeq(bounds.maxSeq);
    }),
    onRpcResult(transport, "teamList", (data) => {
      const team = pickTeam(data);
      if (team) {
        setTeamDef(team);
        setTeamBadge({
          text: team.status || "Active",
          active: team.status === "running",
        });
        if (mode() === "team")
          void renderDiagram(generateTeamMermaid(team, teamStatuses()));
      } else {
        setTeamBadge({ text: "No teams", active: false });
        setSvgHtml(null);
        setEmptyText("No active multi-agent teams found.");
      }
    }),
    onFrameType(transport, "teamEvent", (frame) => {
      const effect = applyTeamEvent(
        teamStatuses(),
        String(frame.method ?? ""),
        frame.data,
      );
      setTeamStatuses(effect.statuses);
      if (effect.badge !== null)
        setTeamBadge({ text: effect.badge, active: effect.badgeActive });
      if (mode() === "team" && teamDef())
        void renderDiagram(generateTeamMermaid(teamDef(), effect.statuses));
    }),
    onFrameType(transport, "catalogEvent", () => {
      if (mode() === "causal" && urn() && currentSeq() === null)
        fetchCausal(urn());
    }),
  ];

  const scrubTimestamp = createMemo(() =>
    timestampForSeq(historyEvents(), currentSeq() ?? maxSeq()),
  );

  return {
    mode,
    urnInput,
    setUrnInput,
    urn,
    teamBadge,
    minSeq,
    maxSeq,
    currentSeq,
    scrubTimestamp,
    mermaidCode,
    svgHtml,
    errorText,
    emptyText,
    inspector,
    setInspector,
    copied,
    fullWidth,
    setFullWidth,
    fetchCausal,
    dispatchScrub,
    switchMode: (next) => {
      setMode(next);
      setInspector(null);
      if (next === "causal") {
        if (whyData()) void renderDiagram(generateCausalMermaid(whyData()));
      } else if (teamDef()) {
        void renderDiagram(generateTeamMermaid(teamDef(), teamStatuses()));
      } else {
        sendRpc(transport, "teamList");
      }
    },
    renderDiagram,
    onOutputClick: (event) => {
      const nodeEl = (event.target as Element | null)?.closest?.(".node");
      if (!nodeEl) return;
      event.stopPropagation();
      const hit = findInspectorHit({
        mode: mode(),
        nodes: graphNodes(),
        teamDef: teamDef(),
        rawNodeId: (nodeEl as HTMLElement).id || "",
        nodeText: nodeEl.textContent || "",
      });
      setInspector(inspectorForHit(hit, teamStatuses()));
    },
    exportSvg: (outputEl) => {
      downloadSvg(
        outputEl,
        svgFileBase(
          urn(),
          mode() === "team" ? "team-task-dag" : "causal-graph",
        ) + ".svg",
      );
    },
    copyMermaid: () => {
      copyText(
        mermaidCode(),
        () => {
          setCopied(true);
          copyTimer = setTimeout(() => setCopied(false), 1500);
        },
        () => setCopied(false),
      );
    },
    dispose: () => {
      for (const off of offs) off();
      if (scrubTimer != null)
        clearTimeout(scrubTimer as ReturnType<typeof setTimeout>);
      if (copyTimer != null)
        clearTimeout(copyTimer as ReturnType<typeof setTimeout>);
    },
  };
}
