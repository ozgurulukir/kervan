import { describe, test } from "node:test";
import assert from "node:assert/strict";
import {
  SESSION_COOKIE_NAME,
  readSessionCookie,
  requestIsSecure,
  serializeSessionCookie,
  SESSION_COOKIE_MAX_AGE_SECONDS,
} from "./sessionCookie.js";

describe("entry-document session cookie (#731)", () => {
  test("the cookie is HttpOnly, SameSite=Strict and max-age bounded (#1199)", () => {
    const cookie = serializeSessionCookie("sekrit", false);
    assert.equal(
      cookie,
      `${SESSION_COOKIE_NAME}=sekrit; HttpOnly; SameSite=Strict; Path=/; Max-Age=${SESSION_COOKIE_MAX_AGE_SECONDS}`,
    );
    assert.equal(SESSION_COOKIE_MAX_AGE_SECONDS, 43200);
    assert.doesNotMatch(cookie, /Expires/);
    assert.doesNotMatch(cookie, /Secure/, "plain HTTP must not set Secure");
  });

  test("Secure is present only for a TLS socket", () => {
    const cookie = serializeSessionCookie("sekrit", true);
    assert.match(cookie, /; Secure$/);
    assert.equal(requestIsSecure({ socket: { encrypted: true } } as any), true);
    assert.equal(requestIsSecure({ socket: {} } as any), false);
    assert.equal(requestIsSecure(undefined), false);
  });

  test("a token cannot inject cookie attributes or response headers", () => {
    const cookie = serializeSessionCookie("a;b\r\nX-Evil: 1", false);
    assert.match(cookie, /^kervan_web_token=a%3Bb%0D%0AX-Evil%3A%201;/);
    assert.doesNotMatch(cookie, /[\r\n]/);
  });

  test("parsing finds the token among unrelated cookies", () => {
    assert.equal(
      readSessionCookie("theme=dark; kervan_web_token=sekrit; tab=1"),
      "sekrit",
    );
    assert.equal(readSessionCookie(" kervan_web_token = sekrit "), "sekrit");
    assert.equal(readSessionCookie("kervan_web_token=a%3Bb"), "a;b");
  });

  test("parsing fails closed on absent, empty or malformed values", () => {
    assert.equal(readSessionCookie(undefined), null);
    assert.equal(readSessionCookie(""), null);
    assert.equal(readSessionCookie("theme=dark"), null);
    assert.equal(readSessionCookie("KERVAN_WEB_TOKEN=sekrit"), null);
    assert.equal(readSessionCookie("kervan_web_token="), "");
    assert.equal(readSessionCookie("kervan_web_token=%E0%A4%A"), null);
    assert.equal(readSessionCookie("no-equals-sign"), null);
  });

  test("serialization and parsing round-trip an arbitrary token", () => {
    const token = "a;b c%20d\r\nX:1";
    const cookie = serializeSessionCookie(token, true).split(";")[0];
    assert.equal(readSessionCookie(cookie), token);
  });
});
