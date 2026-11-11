/**
 * Shared leaf: humanized "time since" formatter for listing commands
 * (cron jobs, wake subscriptions, projects). Pure function with no
 * dependencies, mirroring the colors.js leaf pattern.
 */
export function timeSince(isoDate: string): string {
  const ms = Date.now() - new Date(isoDate).getTime();
  const mins = Math.floor(ms / 60000);
  if (mins < 1) return "just now";
  if (mins < 60) return `${mins}m ago`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return `${hours}h ago`;
  return `${Math.floor(hours / 24)}d ago`;
}
