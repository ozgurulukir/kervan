/**
 * Audio-recorder startup for the CLI `/voice` command.
 *
 * A recorder binary can be missing (spawn 'error') or can spawn successfully
 * and then exit immediately when no audio device is present. The latter emits
 * 'exit'/'close' rather than 'error', so a liveness probe alone leaves the
 * caller waiting forever. This helper treats both as "unavailable", falls
 * back from arecord to rec, and resolves null when neither can start.
 * `spawnFn` is injectable so the immediate-exit path is testable.
 */
import { spawn, type ChildProcess } from "node:child_process";

type SpawnOptions = { stdio: ["pipe", "ignore", "ignore"] };
export type SpawnFn = (
  command: string,
  args: string[],
  options: SpawnOptions,
) => ChildProcess;

const SPAWN_OPTIONS: SpawnOptions = { stdio: ["pipe", "ignore", "ignore"] };
/** Grace period for a recorder to prove it is still alive after spawning. */
const LIVENESS_MS = 50;

export function startVoiceRecorder(
  wavPath: string,
  spawnFn: SpawnFn = spawn as SpawnFn,
): Promise<ChildProcess | null> {
  return new Promise((resolve) => {
    const tryRecorder = (
      command: string,
      args: string[],
      onUnavailable: () => void,
    ): void => {
      let proc: ChildProcess;
      try {
        proc = spawnFn(command, args, SPAWN_OPTIONS);
      } catch {
        onUnavailable();
        return;
      }

      let settled = false;
      const fail = () => {
        if (settled) return;
        settled = true;
        onUnavailable();
      };
      // Missing binary, immediate device failure, or any early death.
      proc.once("error", fail);
      proc.once("exit", fail);
      proc.once("close", fail);

      setTimeout(() => {
        if (settled) return;
        if (!proc.killed && proc.exitCode === null) {
          settled = true;
          resolve(proc);
        } else {
          fail();
        }
      }, LIVENESS_MS);
    };

    tryRecorder(
      "arecord",
      ["-f", "S16_LE", "-r", "16000", "-c", "1", "-t", "wav", wavPath],
      () =>
        tryRecorder(
          "rec",
          ["-r", "16000", "-c", "1", "-b", "16", wavPath],
          () => resolve(null),
        ),
    );
  });
}
