/**
 * Security response headers for the web gateway's static file server.
 *
 * The entry URL carries the session token (`/?token=...`); without a
 * Referrer-Policy every third-party CDN subresource leaks it in Referer.
 * The CSP scopes script/style to 'self' plus the pinned CDN origins
 * (see index.html — every third-party asset carries an SRI hash), and
 * `frame-ancestors 'none'` blocks clickjacking of the operator session.
 * `img-src *` stays permissive on purpose: transcripts render
 * model-produced remote images.
 */
export function securityResponseHeaders(): Record<string, string> {
  return {
    "Content-Security-Policy": [
      "default-src 'self'",
      "script-src 'self' https://cdn.jsdelivr.net https://cdnjs.cloudflare.com",
      "style-src 'self' 'unsafe-inline' https://cdn.jsdelivr.net",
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
