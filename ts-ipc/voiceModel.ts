/**
 * Where `/voice` looks for the whisper.cpp model (#705).
 *
 * The model is a downloaded asset, not kervan state: it is large, re-fetchable,
 * and read-only here. So this resolver follows the state root (a relocated
 * `KERVAN_HOME` must not lose `/voice`) and then falls back — read-only, without
 * copying anything — to the `<real home>/.kervan/models/` location a pre-#705
 * release used, which is where an operator's existing model usually sits.
 */
import * as fs from "node:fs";
import * as path from "node:path";
import { kervanHomeOpt, kervanUserHomeOpt } from "./config.js";

/** Conventional whisper.cpp model name. */
export const WHISPER_MODEL_NAME = "ggml-base.bin";

/** Test seams: the two resolvers and the existence probe. */
export interface VoiceModelSeams {
  /** State root; default `kervanHomeOpt()`. */
  resolve?: () => string | null;
  /** The operator's real home; default `kervanUserHomeOpt()`. */
  userHome?: () => string | null;
  exists?: (file: string) => boolean;
}

/** `<state root>/models/ggml-base.bin`, or `null` when no state root resolves. */
export function stateRootModelPath(seams: VoiceModelSeams = {}): string | null {
  const root = (seams.resolve ?? kervanHomeOpt)();
  return root ? path.join(root, "models", WHISPER_MODEL_NAME) : null;
}

/** `<real home>/.kervan/models/ggml-base.bin`, the pre-#705 location. */
export function legacyModelPath(seams: VoiceModelSeams = {}): string | null {
  const home = (seams.userHome ?? kervanUserHomeOpt)();
  return home ? path.join(home, ".kervan", "models", WHISPER_MODEL_NAME) : null;
}

/**
 * Resolve the model path for this machine: the explicit `WHISPER_MODEL` env
 * override, else a model already present under the state root, else one left in
 * the legacy location, else the state-root path (so the "not found" message
 * names the place to download into).
 *
 * `null` means there is **nowhere** to name: no override and neither a state
 * root nor a real home. A bare `ggml-base.bin` here would turn the download hint
 * into `mkdir -p .` — the cwd-relative model directory #669 deleted.
 */
export function resolveWhisperModel(
  env: NodeJS.ProcessEnv = process.env,
  seams: VoiceModelSeams = {},
): string | null {
  const override = (env.WHISPER_MODEL ?? "").trim();
  if (override !== "") return override;
  const exists = seams.exists ?? fs.existsSync;
  const stateRoot = stateRootModelPath(seams);
  if (stateRoot && exists(stateRoot)) return stateRoot;
  const legacy = legacyModelPath(seams);
  if (legacy && exists(legacy)) return legacy;
  return stateRoot ?? legacy;
}
