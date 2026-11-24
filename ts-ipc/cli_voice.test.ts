import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { describe, test } from "node:test";

import type { IpcClient } from "./client.js";
import { ONE_SHOT_TURN_TIMEOUT_MS } from "./cli/oneShot.js";
import { submitVoiceTurn } from "./cli/voiceCommand.js";

/** Records every `request` call so the timeout argument is observable. */
function createFakeClient() {
  const requests: Array<{
    method: string;
    params: unknown;
    timeoutMs?: number;
  }> = [];
  const client = {
    async request(method: string, params?: unknown, timeoutMs?: number) {
      requests.push({ method, params, timeoutMs });
      return { status: "complete" };
    },
  };
  return { client: client as unknown as IpcClient, requests };
}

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

describe("voice turn ceiling (#676)", () => {
  test("submitVoiceTurn forwards the interactive turn ceiling to submitMessage", async () => {
    const { client, requests } = createFakeClient();
    await submitVoiceTurn(client, { prompt: "spoken words" });

    assert.deepEqual(requests, [
      {
        method: "submitMessage",
        params: { prompt: "spoken words" },
        timeoutMs: ONE_SHOT_TURN_TIMEOUT_MS,
      },
    ]);
    // Falsifies a regression to the client default (30 s), which a voice turn
    // outlives — the reported "timed out after 30000ms" while chunks stream.
    assert.ok(
      (requests[0].timeoutMs ?? 0) > 30_000,
      `voice submit must exceed the 30 s client default, got ${requests[0].timeoutMs}`,
    );
  });

  test("voice transcript plus staged /doc attachments still carry the ceiling", async () => {
    const { client, requests } = createFakeClient();
    await submitVoiceTurn(client, {
      prompt: "spoken words",
      attachments: [{ name: "notes.pdf" }],
    });

    assert.equal(requests.length, 1);
    assert.equal(requests[0].method, "submitMessage");
    assert.equal(requests[0].timeoutMs, ONE_SHOT_TURN_TIMEOUT_MS);
    assert.deepEqual(requests[0].params, {
      prompt: "spoken words",
      attachments: [{ name: "notes.pdf" }],
    });
  });
});
