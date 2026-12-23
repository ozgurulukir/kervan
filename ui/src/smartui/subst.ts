/**
 * Live-data interpolation (#1238, ported from `smartui.js`).
 *
 * Three forms, all resolved against the dataset context built from
 * `spec.data` bindings: `{{ dotted.path }}` in strings, `{% expr %}`
 * inline, and `{$ref: "dotted.path"}` node replacement (with `$default`
 * and a collection-aware fallback). Unresolved lookups render as an
 * em-dash, matching the vanilla renderer.
 *
 * Security: no HTML escaping here by design — every SolidJS sink is a
 * text node (JSX interpolation), so escaped values would render their
 * entities literally. If a raw-HTML sink is ever introduced, ALL
 * substitution paths need escaping, not just this one.
 */
import type { SubstContext } from "./types";

const COLLECTION_REF = /\b(rows|items|children|values|labels|options)\b/;

/** Dotted-path lookup (`a.b.c`); any missing hop yields `undefined`. */
export function lookup(obj: unknown, dotted: unknown): unknown {
  return String(dotted)
    .split(".")
    .reduce<unknown>(
      (acc, k) =>
        acc == null ? undefined : (acc as Record<string, unknown>)[k],
      obj,
    );
}

function renderValue(v: unknown): string {
  if (v === undefined || v === null) return "—";
  return typeof v === "object" ? JSON.stringify(v) : String(v);
}

/** Replace `{{ expr }}` placeholders with context values. */
export function substString(s: unknown, ctx: SubstContext): string {
  return String(s).replace(
    /\{\{\s*([\w-]+(?:\.[\w-]+)*)\s*\}\}/g,
    (_m, expr: string) => renderValue(lookup(ctx, expr)),
  );
}

/** Replace `{% expr %}` inline placeholders with context values. */
export function substInline(str: unknown, data: unknown): string {
  return String(str).replace(
    /\{%\s*([\w-]+(?:\.[\w-]+)*)\s*%\}/g,
    (_m, expr: string) => renderValue(lookup(data, expr)),
  );
}

/**
 * Deep substitution over a spec tree: strings interpolate, arrays map,
 * `{$ref}` objects (optionally with `$default`) resolve against the
 * context (unresolved → `$default`, else `[]` for collection fields,
 * else `"—"`), other objects recurse per key. Pure: the input tree is
 * never mutated. Note: the vanilla renderer required exactly one key,
 * which made its `$default` branch unreachable; accepting the
 * `$ref`+`$default` pair makes the documented fallback real (#1238).
 */
export function subst(node: unknown, ctx: SubstContext): unknown {
  if (typeof node === "string") return substString(substInline(node, ctx), ctx);
  if (Array.isArray(node)) {
    let out: unknown[] | null = null;
    for (let i = 0; i < node.length; i++) {
      const prev = node[i];
      const next = subst(prev, ctx);
      if (next !== prev) {
        if (!out) out = node.slice(0, i);
        out.push(next);
      } else if (out) {
        out.push(prev);
      }
    }
    return out ?? node;
  }
  if (node && typeof node === "object") {
    const rec = node as Record<string, unknown>;
    const keys = Object.keys(rec);
    const isRef =
      "$ref" in rec && keys.every((k) => k === "$ref" || k === "$default");
    if (isRef) {
      const v = lookup(ctx, String(rec.$ref));
      if (v !== undefined && v !== null) return v;
      const fallback = COLLECTION_REF.test(String(rec.$ref)) ? [] : "—";
      return rec.$default !== undefined ? rec.$default : fallback;
    }
    let out: Record<string, unknown> | null = null;
    for (let i = 0; i < keys.length; i++) {
      const k = keys[i];
      const prev = rec[k];
      const next = subst(prev, ctx);
      if (next !== prev) {
        if (!out) {
          out = {};
          for (let j = 0; j < i; j++) out[keys[j]] = rec[keys[j]];
        }
        out[k] = next;
      } else if (out) {
        out[k] = prev;
      }
    }
    return out ?? node;
  }
  return node;
}
