/**
 * Spec normalization (#1238, ported from `smartui.js`): nested tree and
 * flat `{root, elements}` specs both reduce to a list of root nodes.
 * The flat conversion is cycle/depth/budget guarded (#898): a hostile or
 * degenerate graph degrades to fewer nodes, never an unbounded walk.
 */
import type { FlatSpec, SpecNode } from "./types";

const FLAT_MAX_DEPTH = 50;
const FLAT_BUDGET = 1000;

function isRecord(v: unknown): v is Record<string, unknown> {
  return Boolean(v) && typeof v === "object" && !Array.isArray(v);
}

/** True when `spec` carries the flat `{root, elements}` shape. */
export function isFlatSpec(spec: unknown): spec is FlatSpec {
  return isRecord(spec) && spec.root != null && "elements" in spec;
}

/**
 * Flatten a `{root, elements}` spec into a nested tree. Element `type` is
 * matched case-insensitively (lowercased here); `props` spread onto the
 * node; `children` ids recurse. Cycles, depth > 50 and a 1000-node budget
 * all cut branches to `null` (filtered out by the parent).
 */
export function flatToTree(spec: unknown): SpecNode | null {
  if (!isRecord(spec) || spec.root == null) return null;
  const els: Record<string, unknown> = isRecord(spec.elements)
    ? spec.elements
    : {};
  const visiting = new Set<string>();
  let budget = FLAT_BUDGET;

  const build = (id: unknown, depth: number): SpecNode | null => {
    if (depth > FLAT_MAX_DEPTH || budget <= 0) return null;
    const key = String(id ?? "");
    if (visiting.has(key)) return null;
    if (!Object.hasOwn(els, key)) return null;
    const e = els[key];
    if (!isRecord(e)) return null;
    budget -= 1;
    visiting.add(key);
    const props: Record<string, unknown> = isRecord(e.props) ? e.props : {};
    const node: SpecNode = { type: String(e.type).toLowerCase(), ...props };
    if (Array.isArray(e.children) && e.children.length) {
      node.children = e.children
        .map((c) => build(c, depth + 1))
        .filter((n): n is SpecNode => n !== null);
    }
    visiting.delete(key);
    return node;
  };

  return build(spec.root, 0);
}

/**
 * Reduce any accepted spec shape to root nodes to render, or `null` when
 * the spec is unusable. A typed node renders itself; a bare
 * `{children: [...]}` renders each entry; an array renders each entry.
 */
export function specRootNodes(spec: unknown): SpecNode[] | null {
  let tree: unknown = spec;
  if (isFlatSpec(spec)) tree = flatToTree(spec);
  if (Array.isArray(tree)) {
    return tree.filter(isRecord) as SpecNode[];
  }
  if (!isRecord(tree)) return null;
  if (typeof tree.type === "string" && tree.type) return [tree as SpecNode];
  if (Array.isArray(tree.children)) {
    return tree.children.filter(isRecord) as SpecNode[];
  }
  return [tree as SpecNode];
}

/** Deep clone via JSON (specs are JSON values by construction). */
export function cloneSpec<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T;
}
