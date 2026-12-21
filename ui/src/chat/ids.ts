let sequence = 0;

export function makeId(prefix = "row"): string {
  sequence += 1;
  return `${prefix}-${sequence}`;
}

export function resetIdsForTests(): void {
  sequence = 0;
}
