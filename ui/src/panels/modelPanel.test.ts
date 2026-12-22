// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { CUSTOM_MODEL, modelConfigOf, modelOptionsOf } from "./ModelPanel";

describe("modelConfigOf", () => {
  it("reads the primary, masked key, and fallback chain", () => {
    const config = modelConfigOf({
      primary_model: "m1",
      primary_api_type: "anthropic",
      primary_base_url: "https://api.example",
      primary_api_key_masked: "sk-***",
      primary_context_window: 200000,
      primary_threshold_ratio: 0.8,
      fallback_chain: [
        { model: "m2", api_type: "openai" },
        { model: "", api_type: "x" },
        "junk",
      ],
    });
    expect(config.primary).toBe("m1");
    expect(config.keyMasked).toBe("sk-***");
    expect(config.contextWindow).toBe(200000);
    expect(config.thresholdRatio).toBe(0.8);
    expect(config.fallbacks).toEqual([{ model: "m2", apiType: "openai" }]);
  });

  it("defaults the threshold and tolerates malformed replies", () => {
    expect(modelConfigOf(null).thresholdRatio).toBe(0.7);
    expect(modelConfigOf("junk").primary).toBe("");
    expect(modelConfigOf(undefined).fallbacks).toEqual([]);
  });
});

describe("modelOptionsOf", () => {
  it("stars the primary, dedupes fallbacks, and appends custom", () => {
    const config = modelConfigOf({
      primary_model: "m1",
      fallback_chain: [
        { model: "m1" },
        { model: "m2", api_type: "openai" },
        { model: "m2" },
      ],
    });
    expect(modelOptionsOf(config)).toEqual([
      { value: "m1", label: "\u2605 m1 (primary)" },
      { value: "m2", label: "m2 (openai)" },
      { value: CUSTOM_MODEL, label: "\u270F\uFE0F Custom model\u2026" },
    ]);
  });
});
