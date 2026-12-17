/**
 * Startup banner for the web gateway. Kept out of `server.ts` (which is at its
 * file-length cap) and token-safe by construction: `token` is a parameter so
 * tests can prove that no source (env, config, generated) reaches a log line.
 */
export function startupLogLines(
  host: string,
  port: number,
  token: string,
  cwd: string,
  daemonPid: number,
  publicDir: string,
): string[] {
  void token;
  const displayHost = host === "0.0.0.0" ? "localhost" : host;
  const nonLoopback =
    host !== "127.0.0.1" && host !== "localhost" && host !== "::1";
  return [
    `\nKervan Web running at http://${displayHost}:${port}/?token=[REDACTED]`,
    `   Address: ${displayHost}:${port}`,
    "   Auth: set KERVAN_WEB_TOKEN or web.token in config, then append the token to the URL above",
    `   Host: ${host} (localhost-only default; --host 0.0.0.0 enables UNENCRYPTED LAN access)`,
    ...(nonLoopback
      ? [
          "   WARNING: plaintext HTTP on a non-loopback bind — the token and session cookie travel unencrypted; terminate TLS in front of this gateway.",
        ]
      : []),
    `   CWD: ${cwd}`,
    `   Daemon: pid=${daemonPid}`,
    `   Public: ${publicDir}\n`,
  ];
}
