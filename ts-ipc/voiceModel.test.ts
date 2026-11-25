import assert from "node:assert/strict";
import * as path from "node:path";
import { test } from "node:test";
import {
  WHISPER_MODEL_NAME,
  legacyModelPath,
  resolveWhisperModel,
  stateRootModelPath,
} from "./voiceModel.js";

const seams = (
  root: string | null,
  home: string | null,
  existing: string[] = [],
) => ({
  resolve: () => root,
  userHome: () => home,
  exists: (file: string) => existing.includes(file),
});

test("paths hang off the state root and the real home respectively", () => {
  assert.equal(
    stateRootModelPath(seams("/srv/kervan", "/home/operator")),
    path.join("/srv/kervan", "models", WHISPER_MODEL_NAME),
  );
  assert.equal(
    legacyModelPath(seams("/srv/kervan", "/home/operator")),
    path.join("/home/operator", ".kervan", "models", WHISPER_MODEL_NAME),
  );
  // No state root ⇒ no state-root path, but the real home is still addressable.
  assert.equal(stateRootModelPath(seams(null, "/home/operator")), null);
});

test("an explicit WHISPER_MODEL always wins", () => {
  const state = path.join("/srv/kervan", "models", WHISPER_MODEL_NAME);
  assert.equal(
    resolveWhisperModel(
      { WHISPER_MODEL: "/models/mine.bin" },
      seams("/srv/kervan", "/home/o", [state]),
    ),
    "/models/mine.bin",
  );
  // A blank override is unset, not a path (the #181 trimming rule).
  assert.equal(
    resolveWhisperModel(
      { WHISPER_MODEL: "   " },
      seams("/srv/kervan", "/home/o", [state]),
    ),
    state,
  );
});

test("a model present under the state root is preferred over the legacy one", () => {
  const state = path.join("/srv/kervan", "models", WHISPER_MODEL_NAME);
  const legacy = path.join("/home/o", ".kervan", "models", WHISPER_MODEL_NAME);
  assert.equal(
    resolveWhisperModel({}, seams("/srv/kervan", "/home/o", [state, legacy])),
    state,
  );
});

// Regression (#705): relocating KERVAN_HOME must not break `/voice` for an
// operator whose model is still in the real home — the legacy path is read, not
// copied and not downloaded again.
test("falls back to the pre-#705 real-home model read-only", () => {
  const legacy = path.join("/home/o", ".kervan", "models", WHISPER_MODEL_NAME);
  assert.equal(
    resolveWhisperModel({}, seams("/srv/kervan", "/home/o", [legacy])),
    legacy,
  );
});

test("with nothing on disk, the message points at the state root", () => {
  assert.equal(
    resolveWhisperModel({}, seams("/srv/kervan", "/home/o")),
    path.join("/srv/kervan", "models", WHISPER_MODEL_NAME),
  );
  // No state root at all: fall back to the legacy location so the hint is usable.
  assert.equal(
    resolveWhisperModel({}, seams(null, "/home/o")),
    path.join("/home/o", ".kervan", "models", WHISPER_MODEL_NAME),
  );
});

test("with no coverride, no state root and no home there is no path to name", () => {
  // A bare `ggml-base.bin` here became `mkdir -p .` in the /voice hint — the
  // cwd-relative model directory #669 deleted. Nothing to name means null.
  assert.equal(resolveWhisperModel({}, seams(null, null)), null);
  // A blank WHISPER_MODEL is unset (issue #181 semantics), not a path.
  assert.equal(
    resolveWhisperModel({ WHISPER_MODEL: "   " }, seams(null, null)),
    null,
  );
});
