/**
 * Entry-URL credential hygiene (#733) migrated from `entryAuth.js`.
 *
 * Every read of `?token=` goes through `URL`, never a string match; the token is
 * stripped from the address bar as soon as the client boots, and the HttpOnly
 * cookie remains the only credential store.
 */
export interface LocationLike {
  href: string;
  assign(url: string): void;
}

export interface HistoryLike {
  replaceState(data: unknown, unused: string, url: string): void;
}

export interface EntryAuthEnv {
  location?: LocationLike;
  history?: HistoryLike;
  prompt?: (message: string) => string | null;
}

function browserLocation(): LocationLike {
  if (typeof window === "undefined") {
    throw new Error(
      "Cannot read the location because no browser window exists. To fix, pass an explicit location.",
    );
  }
  return window.location as unknown as LocationLike;
}

function browserHistory(): HistoryLike {
  if (typeof window === "undefined") {
    throw new Error(
      "Cannot rewrite history because no browser window exists. To fix, pass an explicit history.",
    );
  }
  return window.history as unknown as HistoryLike;
}

export function stripTokenFromAddressBar(
  loc?: LocationLike,
  hist?: HistoryLike,
): boolean {
  try {
    const location = loc ?? browserLocation();
    const url = new URL(location.href);
    if (!url.searchParams.has("token")) return false;
    url.searchParams.delete("token");
    (hist ?? browserHistory()).replaceState(
      null,
      "",
      url.pathname + url.search + url.hash,
    );
    return true;
  } catch {
    return false;
  }
}

export function promptAndReauthenticate(
  loc?: LocationLike,
  env: EntryAuthEnv = {},
): boolean {
  const promptFn =
    env.prompt ??
    (typeof window !== "undefined" && typeof window.prompt === "function"
      ? (message: string) => window.prompt(message)
      : null);
  if (!promptFn) return false;
  const prompted = promptFn(
    "Enter Kervan Web authentication token (from server startup terminal log):",
  );
  const fresh = prompted ? prompted.trim() : "";
  if (!fresh) return false;
  const location = loc ?? env.location ?? browserLocation();
  const url = new URL(location.href);
  url.searchParams.set("token", fresh);
  location.assign(url.pathname + url.search + url.hash);
  return true;
}
