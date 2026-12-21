import { describe, expect, it } from "vitest";
import { promptAndReauthenticate, stripTokenFromAddressBar } from "./entryAuth";

describe("entryAuth", () => {
  it("strips ?token= through URL and preserves path/search/hash", () => {
    const calls: Array<[string, string, string]> = [];
    const loc = {
      href: "https://host.test/ws?x=1&token=secret#frag",
      assign: () => {},
    };
    const hist = {
      replaceState: (_d: unknown, _u: string, url: string) => {
        calls.push([String(_d), _u, url]);
      },
    };
    expect(stripTokenFromAddressBar(loc, hist)).toBe(true);
    expect(calls).toEqual([["null", "", "/ws?x=1#frag"]]);
    expect(
      stripTokenFromAddressBar(
        { href: "https://host.test/ws", assign: () => {} },
        hist,
      ),
    ).toBe(false);
    expect(
      stripTokenFromAddressBar({ href: "not a url", assign: () => {} }, hist),
    ).toBe(false);
  });

  it("prompts for a fresh token and navigates to the entry URL", () => {
    const assigned: string[] = [];
    const loc = {
      href: "https://host.test/ws?x=1#frag",
      assign: (url: string) => assigned.push(url),
    };
    expect(promptAndReauthenticate(loc, { prompt: () => "  fresh  " })).toBe(
      true,
    );
    expect(assigned).toEqual(["/ws?x=1&token=fresh#frag"]);
    expect(promptAndReauthenticate(loc, { prompt: () => "  " })).toBe(false);
    expect(promptAndReauthenticate(loc, { prompt: () => null })).toBe(false);
  });
});
