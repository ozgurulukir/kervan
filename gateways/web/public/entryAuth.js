// Credential and entry-URL hygiene for the web gateway client.
//
// Split out of `reconnect.js` so each bundle keeps one responsibility: this one
// owns the session secret, that one owns the connection state machine. What
// lives here is the failure the address bar creates —
//
// **Token in the address bar.** The printed entry URL carries `?token=…`, so the
// session secret lands in browser history, in any screenshot, and in whatever
// gets pasted into a chat. The entry document has already set an HttpOnly
// session cookie by then, so the address-bar copy is pure liability: it is
// scrubbed as soon as the client boots, and re-authentication puts it back only
// for the navigation that refreshes the cookie.
//
// Every read of the parameter goes through `URL`, never a string match, and no
// script-visible store is used: the HttpOnly cookie is the only one (#733).
(function () {
  "use strict";

  /**
   * Drop the session parameter from the address bar without reloading.
   * Idempotent, and tolerant of a location it cannot parse.
   */
  function stripTokenFromAddressBar(loc, hist) {
    try {
      const url = new URL((loc || window.location).href);
      if (!url.searchParams.has("token")) return false;
      url.searchParams.delete("token");
      (hist || window.history).replaceState(
        null,
        "",
        url.pathname + url.search + url.hash,
      );
      return true;
    } catch {
      return false;
    }
  }

  /**
   * Prompt for a fresh secret and navigate to the entry URL carrying it, so the
   * entry document sets the HttpOnly session cookie and reloads. Returns
   * whether a navigation was started; a cancelled or blank answer is `false`
   * and the caller keeps its retry control armed.
   */
  function promptAndReauthenticate(loc) {
    const prompted = window.prompt(
      "Enter Kervan Web authentication token (from server startup terminal log):",
    );
    const fresh = prompted ? prompted.trim() : "";
    if (!fresh) return false;
    const targetLoc = loc || window.location;
    const url = new URL(targetLoc.href);
    url.searchParams.set("token", fresh);
    targetLoc.assign(url.pathname + url.search + url.hash);
    return true;
  }

  window.KervanEntryAuth = {
    stripTokenFromAddressBar,
    promptAndReauthenticate,
  };
})();
