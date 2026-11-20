import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import type { ChildProcess } from "node:child_process";
import { startVoiceRecorder, type SpawnFn } from "./cli/voiceRecorder.js";

function fakeRecorder(exitsImmediately: boolean): ChildProcess {
  const proc = new EventEmitter() as EventEmitter & {
    killed: boolean;
    exitCode: number | null;
    kill: () => boolean;
  };
  proc.killed = false;
  proc.exitCode = null;
  proc.kill = () => {
    proc.killed = true;
    return true;
  };
  if (exitsImmediately) {
    // Emit on the next tick so the helper has attached its listeners.
    process.nextTick(() => {
      proc.exitCode = 1;
      proc.emit("exit", 1, null);
    });
  }
  return proc as unknown as ChildProcess;
}

describe("startVoiceRecorder", () => {
  it("falls back to rec and resolves null when arecord exits immediately", async () => {
    const commands: string[] = [];
    const spawnFn: SpawnFn = (command) => {
      commands.push(command);
      return fakeRecorder(true);
    };
    const result = await startVoiceRecorder("/tmp/voice.wav", spawnFn);
    assert.equal(result, null);
    assert.deepEqual(commands, ["arecord", "rec"]);
  });

  it("resolves a live arecord process without spawning rec", async () => {
    const live = fakeRecorder(false);
    const commands: string[] = [];
    const spawnFn: SpawnFn = (command) => {
      commands.push(command);
      return live;
    };
    const result = await startVoiceRecorder("/tmp/voice.wav", spawnFn);
    assert.equal(result, live);
    assert.deepEqual(commands, ["arecord"]);
  });
});
