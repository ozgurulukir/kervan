/**
 * Progress maths (#1238, pure — kept out of the .tsx so node tests can
 * import it without a DOM runtime). Same clamping as the vanilla
 * renderer: max defaults to 100, value clamps into `[0, max]`.
 */

/** Pure: clamp a progress value into `[0, max]` (max defaults to 100). */
export function clampProgress(
  value: unknown,
  max: unknown,
): { value: number; max: number } {
  const m = Number(max) || 100;
  const v = Math.max(0, Math.min(m, Number(value) || 0));
  return { value: v, max: m };
}

/** Pure: fill width % for a clamped progress pair. */
export function progressPercent(value: unknown, max: unknown): number {
  const c = clampProgress(value, max);
  return (c.value / c.max) * 100;
}
