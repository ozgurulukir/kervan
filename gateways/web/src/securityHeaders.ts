/**
 * Security response headers for the web gateway's static file server.
 *
 * The entry URL carries the session token (`/?token=...`); without a
 * Referrer-Policy every subresource leaks it in Referer. The CSP is
 * strictly self-scoped (#468 finding 3): every script and stylesheet is
 * vendored under public/vendor/ — no third-party origins may serve script,
 * so an injected tag pointing at a public CDN cannot execute (a policy
 * cannot bind subresource integrity). `frame-ancestors 'none'` blocks
 * clickjacking of the operator session. `img-src *` stays permissive on
 * purpose: transcripts render model-produced remote images.
 */
export function securityResponseHeaders(): Record<string, string> {
  return {
    "Content-Security-Policy": [
      "default-src 'self'",
      "script-src 'self'",
      "style-src 'self' 'unsafe-inline'",
      "img-src * data: blob:",
      "media-src 'self' data: blob:",
      "worker-src 'self' blob:",
      "font-src 'self' data:",
      "connect-src 'self'",
      "base-uri 'self'",
      "form-action 'self'",
      "frame-ancestors 'none'",
    ].join("; "),
    "Referrer-Policy": "no-referrer",
    "X-Content-Type-Options": "nosniff",
  };
}
