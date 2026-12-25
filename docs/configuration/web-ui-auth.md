# Web UI Authentication

[Home](../../README.md) > [configuration](./README.md) > **Web UI Authentication**

## Web UI authentication (#1199)

- A successful `?token=...` navigation to the entry document sets one
  `HttpOnly; SameSite=Strict; Path=/` cookie named `kervan_web_token`. The cookie
  carries an HMAC-signed, expiring session credential — **never the master
  token** — with `Max-Age=43200` (12 h) and `Secure` only when the request is
  TLS. Plain-HTTP navigations, `/api/auth`, and the WebSocket upgrade all accept
  it, so F5 / pull-to-refresh / tab restore survive the address-bar token scrub.
- `web.token` / `KERVAN_WEB_TOKEN` must be at least 24 characters with at least
  4 distinct characters; short or low-entropy values are refused at
  startup. Generate one with `openssl rand -hex 32`.
- Starting the gateway on a non-loopback interface without TLS logs a plaintext
  LAN warning: the master token and session credential travel unencrypted on
  that segment.
- Failures on the entry document, `/api/auth`, and the WebSocket upgrade share
  one bounded, injected-clock throttle: repeated bad credentials return
  `401` → `429` with `Retry-After`; a successful request clears the backoff.

Previous: [Provider Routing Headers](provider-routing-headers.md) | [Index](./README.md) | Next: [MCP Servers](mcp-servers.md)
