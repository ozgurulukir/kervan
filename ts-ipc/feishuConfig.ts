/** Parsing helpers for the Feishu gateway's configuration section (#1202). */

/** Keep only non-empty string IDs; malformed entries never widen a policy. */
export function filterFeishuIds(value: unknown): string[] {
  return Array.isArray(value)
    ? value.filter(
        (id: unknown): id is string => typeof id === "string" && id.length > 0,
      )
    : [];
}

/**
 * Explicit opt-in for "any non-empty sender id" when `allowedUserIds` is
 * empty. Only the boolean `true` opts in: a string like "true", `1`, or a
 * truthy object must not silently open the gateway.
 */
export function parseFeishuAllowAnySender(value: unknown): boolean {
  return value === true;
}
