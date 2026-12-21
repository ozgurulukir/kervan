import { describe, expect, it } from "vitest";
import { rpcResultError } from "./rpcErrorGuard";

describe("rpcResultError", () => {
  it("returns the error string for rejected rpcResult frames only", () => {
    expect(
      rpcResultError({
        type: "rpcResult",
        method: "x",
        data: { error: "boom" },
      }),
    ).toBe("boom");
    expect(rpcResultError({ type: "rpcResult", data: { error: 42 } })).toBe(
      "42",
    );
    expect(
      rpcResultError({ type: "rpcResult", data: { error: "" } }),
    ).toBeNull();
    expect(rpcResultError({ type: "rpcResult", data: {} })).toBeNull();
    expect(
      rpcResultError({ type: "stream", data: { error: "boom" } }),
    ).toBeNull();
    expect(rpcResultError(null)).toBeNull();
  });
});
