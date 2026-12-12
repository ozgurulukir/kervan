/**
 * Degrade a `smartui` fenced JSON spec to readable plain text (#889).
 *
 * Only the Kervan web gateway renders rich UI. Every other surface (CLI, TUI,
 * Telegram, Feishu, WhatsApp) calls `replaceSmartuiFences` on the whole message
 * so the raw JSON never reaches the user. Pure and dependency-free: no imports,
 * no DOM, no Node APIs, so the same summary is produced everywhere.
 */

const SMARTUI_FALLBACK =
  "[SmartUI panel — renders only in the Kervan web gateway]";
const MAX_DEPTH = 50;
const HEADING_LEVELS = new Set([1, 2, 3, 4, 5, 6]);

// The language token is the FIRST whitespace-delimited word of the info
// string — the same rule the web renderer applies (`split(/\s+/)[0]`) — so
// ```smartui status converts here and renders rich there; an info suffix must
// never mean raw JSON on one surface and components on another. A fence
// closes only at line start (CommonMark), never at an inline triple-backtick,
// which would truncate the body into fragments.
const FENCE =
  /```smartui(?:[ \t]+[^\n]*)?[ \t]*\r?\n([\s\S]*?)\n[ \t]*```(?=[ \t]*\r?\n|$)/g;
const UNCLOSED_FENCE = /```smartui(?:[ \t]+[^\n]*)?[ \t]*\r?\n([\s\S]*)$/;

type Node = Record<string, unknown>;

function asString(value: unknown): string {
  return value == null ? "" : String(value);
}

function asArray(value: unknown): unknown[] {
  return Array.isArray(value) ? value : [];
}

function asNode(value: unknown): Node | null {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Node)
    : null;
}

function joinBlocks(blocks: string[]): string {
  return blocks
    .map((block) => block.trim())
    .filter(Boolean)
    .join("\n\n");
}

function joinLines(lines: string[]): string {
  return lines
    .map((line) => line.trim())
    .filter(Boolean)
    .join("\n");
}

/** Text of a table cell: a scalar, or `{ text }` (tone ignored in text). */
function cellText(cell: unknown): string {
  const node = asNode(cell);
  return node ? asString(node.text) : asString(cell);
}

type Renderer = (node: Node, depth: number) => string;

const RENDERERS: Record<string, Renderer> = {
  heading: (node) => {
    const level = Number(node.level);
    const text = asString(node.text);
    return HEADING_LEVELS.has(level) ? `${"#".repeat(level)} ${text}` : text;
  },
  text: (node) => asString(node.text),
  card: (node, depth) => {
    const parts: string[] = [];
    if (node.title) parts.push(`**${asString(node.title)}**`);
    for (const child of asArray(node.children)) {
      parts.push(renderNode(child, depth + 1));
    }
    return joinBlocks(parts);
  },
  metrics: (node) =>
    joinLines(
      asArray(node.items).map((item) => {
        const metric = asNode(item) ?? {};
        const line = `${asString(metric.label)}: ${asString(metric.value)}`;
        return metric.delta ? `${line} (${asString(metric.delta)})` : line;
      }),
    ),
  table: (node) => {
    const columns = asArray(node.columns);
    const header = columns.map((column) => asString(asNode(column)?.label));
    const lines = [
      `| ${header.join(" | ")} |`,
      `| ${header.map(() => "---").join(" | ")} |`,
    ];
    for (const row of asArray(node.rows)) {
      const cells = asArray(row);
      const texts = header.map((_, i) => cellText(cells[i]));
      lines.push(`| ${texts.join(" | ")} |`);
    }
    return lines.join("\n");
  },
  status: (node) =>
    joinLines(
      asArray(node.items).map((item) => {
        const entry = asNode(item) ?? {};
        const line = `- ${asString(entry.label)}: ${asString(entry.state)}`;
        return entry.detail ? `${line} (${asString(entry.detail)})` : line;
      }),
    ),
  alert: (node) => {
    const tone = asString(node.tone).toLowerCase();
    const prefix = tone === "warn" || tone === "error" ? "[!] " : "";
    const title = asString(node.title);
    const text = asString(node.text);
    const head = title ? `${title}: ${text}` : text;
    return `${prefix}${head} (panel available in the web UI)`;
  },
  progress: (node) => {
    const max = Number(node.max) || 100;
    return `${asString(node.label)}: ${asString(node.value)}/${max} (panel available in the web UI)`;
  },
  list: (node) => {
    const ordered = Boolean(node.ordered);
    return joinLines(
      asArray(node.items).map((item, i) => {
        const entry = asNode(item);
        let text: string;
        if (entry) {
          text = asString(entry.text);
          if (entry.href) text += ` (${asString(entry.href)})`;
          if (entry.detail) text += ` — ${asString(entry.detail)}`;
        } else {
          text = asString(item);
        }
        return `${ordered ? `${i + 1}.` : "-"} ${text}`;
      }),
    );
  },
  links: (node) =>
    joinLines(
      asArray(node.items).map((item) => {
        const link = asNode(item) ?? {};
        return `- ${asString(link.label)} (${asString(link.href)})`;
      }),
    ),
  actions: (node) =>
    joinLines(
      asArray(node.items).map((item) => {
        const action = asNode(item) ?? {};
        return `- ${asString(action.label)}: ${asString(action.prompt)}`;
      }),
    ),
  kv: (node) =>
    joinLines(
      asArray(node.items).map((item) => {
        const pair = asNode(item) ?? {};
        return `${asString(pair.k)}: ${asString(pair.v)}`;
      }),
    ),
  timeline: (node) =>
    joinLines(
      asArray(node.items).map((item) => {
        const entry = asNode(item) ?? {};
        const when = asString(entry.when);
        const title = asString(entry.title);
        let line = when ? `${when} — ${title}` : title;
        if (entry.detail) line += `: ${asString(entry.detail)}`;
        return `- ${line}`;
      }),
    ),
  chart: (node) => {
    const labels = asArray(node.labels);
    const values = asArray(node.values);
    const pairs = labels
      .map((label, i) => `${asString(label)}: ${asString(values[i])}`)
      .join(", ");
    const title = asString(node.title);
    return title ? `${title} — ${pairs}` : pairs;
  },
  form: (node) => {
    const title = asString(node.title);
    const fields = asArray(node.fields).length;
    return `Form "${title}" (${fields} fields) — available in the web UI`;
  },
  "activity-feed": (node) =>
    `${asString(node.title) || "Activity feed"} — panel available in the web UI`,
  telemetry: (node) =>
    `${asString(node.title) || "Telemetry"} — panel available in the web UI`,
};

function renderNode(node: unknown, depth: number): string {
  if (depth > MAX_DEPTH) return "[…]";
  const entry = asNode(node);
  if (!entry) return asString(node);
  const type = asString(entry.type).toLowerCase();
  const render = RENDERERS[type];
  return render
    ? render(entry, depth)
    : `[unsupported SmartUI component: ${type}]`;
}

/** Budget on distinct elements resolved in a flat graph. A shared-subtree DAG
 * is legitimate (`elements` exists so specs can reuse nodes); what must never
 * happen is work proportional to the number of root-to-leaf PATHS. */
const MAX_FLAT_NODES = 2000;

/** Budget on rendered TEXT. Node memoization bounds the walk, not the
 * output: a 30-layer x 2-wide diamond has 60 elements but its text doubles
 * every layer, and would grow past the V8 heap before `MAX_FLAT_NODES`. */
const MAX_RENDERED_CHARS = 100_000;

/** Render a flat `{root, elements}` graph to text.
 *
 * Memoized per element id and cycle-guarded, so a diamond of shared subtrees
 * costs O(elements), not O(paths); the unmemoized walk went exponential and
 * OOM-aborted the process (an uncatchable V8 heap crash). Either budget throws
 * the RangeError `convertFence` degrades on. */
function renderFlat(spec: Node): string {
  const elements = asNode(spec.elements) ?? {};
  const memo = new Map<string, string>();
  const visiting = new Set<string>();
  let budget = MAX_FLAT_NODES;
  let renderedChars = 0;
  const resolve = (id: unknown): string => {
    const key = asString(id);
    if (memo.has(key)) return memo.get(key) as string;
    if (visiting.has(key)) return ""; // reference cycle: drop the back-edge
    const element = asNode(elements[key]);
    if (!element) return "";
    visiting.add(key);
    const node: Node = {
      type: asString(element.type).toLowerCase(),
      ...(asNode(element.props) ?? {}),
    };
    const texts = asArray(element.children).map(resolve);
    // `card` joins its children, memo hits included: a thousand references
    // to one 90k-char child are a 90M-char join, and the check on the
    // element's own text below would only run once it had been built.
    if (
      node.type === "card" &&
      texts.reduce((n, text) => n + text.length, 0) > MAX_RENDERED_CHARS
    )
      throw new RangeError("SmartUI rendered output budget exceeded");
    const children = texts.filter(Boolean);
    if (children.length > 0) node.children = children;
    visiting.delete(key);
    if (budget <= 0)
      throw new RangeError("SmartUI graph expansion budget exceeded");
    budget -= 1;
    const text = renderNode(node, 0);
    renderedChars += text.length;
    if (renderedChars > MAX_RENDERED_CHARS)
      throw new RangeError("SmartUI rendered output budget exceeded");
    memo.set(key, text);
    return text;
  };
  return resolve(spec.root);
}

function renderSpec(spec: unknown): string {
  if (Array.isArray(spec)) {
    return joinBlocks(spec.map((node) => renderNode(node, 0)));
  }
  const root = asNode(spec);
  if (!root) return "";
  if (root.root != null && root.elements != null) {
    return renderFlat(root);
  }
  if (typeof root.type === "string") return renderNode(root, 0);
  if (Array.isArray(root.children)) {
    return joinBlocks(root.children.map((node) => renderNode(node, 0)));
  }
  return "";
}

/** Convert one parsed smartui spec (any of the 4 root shapes) to readable text.
 *
 * May throw RangeError on a degenerate graph (depth or element budget
 * exceeded) — the fence path catches it and degrades to the fallback note, so
 * a direct caller must be prepared to do the same. Exported for tests and for
 * surfaces that already own a try boundary. */
export function smartuiToText(spec: unknown): string {
  const text = renderSpec(spec).trim();
  return text || SMARTUI_FALLBACK;
}

function convertFence(body: string): string {
  try {
    return smartuiToText(JSON.parse(body.trim()));
  } catch {
    return SMARTUI_FALLBACK;
  }
}

/** Replace every non-web ```smartui fence in `text` with a readable text summary. */
export function replaceSmartuiFences(text: string): string {
  if (!text.includes("```smartui")) return text;
  const closed = text.replace(FENCE, (_match, body: string) =>
    convertFence(body),
  );
  return closed.replace(UNCLOSED_FENCE, SMARTUI_FALLBACK);
}
