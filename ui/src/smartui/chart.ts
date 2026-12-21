/**
 * Chart maths (#1238, pure — kept out of the .tsx so node tests can
 * import it without a DOM runtime).
 */

/** Pure: bar height % for one chart point (min 3% so tiny bars stay visible). */
export function chartBarHeight(value: unknown, max: unknown): number {
  const m = Math.max(1, Number(max) || 0);
  const v = Number(value) || 0;
  return Math.max(3, Math.round((v / m) * 100));
}
