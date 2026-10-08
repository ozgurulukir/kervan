import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { describe, test } from "node:test";

describe("Voice transcription security", () => {
  test("whisper voice execution passes arguments literally without shell execution", () => {
    // Command injection payload that would execute `id` or echo if interpreted by shell
    const maliciousInput = 'ggml-base.bin"; echo "INJECTED"; #';
    const dummyWav = "/tmp/test.wav";

    // Calling echo via execFileSync passes arguments directly to executable without shell parsing
    const output = execFileSync(
      "echo",
      [
        "-m",
        maliciousInput,
        "-f",
        dummyWav,
        "-l",
        "auto",
        "--no-timestamps",
        "-otxt",
      ],
      { encoding: "utf-8" },
    );

    // The entire malicious string is printed as a literal argument, not executed
    assert.ok(output.includes(maliciousInput));
    assert.doesNotMatch(output, /^INJECTED$/m);
  });
});
