import { describe, it, afterEach, beforeEach } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import {
  saveBase64Image,
  ensureImageDir,
  IMAGE_DIR,
  imageDir,
  imageFileExt,
} from "./images.js";

const isWin = process.platform === "win32";

describe("images.ts - image saving and directory management", () => {
  const testFilesToClean: string[] = [];
  let sandbox: string | undefined;
  let prevEnv: string | undefined;

  beforeEach(() => {
    prevEnv = process.env.KERVAN_IMAGE_DIR;
    // Hermetic: every write lands in a per-test sandbox under the OS
    // temp root, never the real image directory.
    sandbox = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-images-test-"));
    process.env.KERVAN_IMAGE_DIR = path.join(sandbox, "kervan-images");
  });

  afterEach(() => {
    for (const file of testFilesToClean) {
      if (fs.existsSync(file)) {
        try {
          fs.unlinkSync(file);
        } catch {}
      }
    }
    testFilesToClean.length = 0;
    if (prevEnv === undefined) delete process.env.KERVAN_IMAGE_DIR;
    else process.env.KERVAN_IMAGE_DIR = prevEnv;
    if (sandbox) {
      try {
        fs.rmSync(sandbox, { recursive: true, force: true });
      } catch {}
    }
    sandbox = undefined;
  });

  it("ensureImageDir creates the directory if it does not exist", () => {
    ensureImageDir();
    assert.equal(fs.existsSync(imageDir()), true);
  });

  it("imageDir defaults under os.tmpdir(), never a hardcoded /tmp literal (#1497)", () => {
    delete process.env.KERVAN_IMAGE_DIR;
    const derived = imageDir();
    assert.ok(derived.startsWith(path.resolve(os.tmpdir())));
    assert.ok(derived.endsWith(path.join("kervan-images")));
    // The env override wins when absolute...
    if (sandbox) {
      process.env.KERVAN_IMAGE_DIR = path.join(sandbox, "x");
      assert.equal(imageDir(), path.join(sandbox, "x"));
    }
    // ...but a relative override is ignored rather than redirected into cwd.
    process.env.KERVAN_IMAGE_DIR = "relative-evil";
    assert.ok(imageDir().startsWith(path.resolve(os.tmpdir())));
    // IMAGE_DIR remains an absolute snapshot for existing readers.
    assert.ok(path.isAbsolute(IMAGE_DIR));
  });

  it(
    "imageDir ignores an override pointing outside os.tmpdir() (#1497)",
    { skip: isWin },
    () => {
      // A sandboxed temp root under cwd is, by construction, outside
      // os.tmpdir(); a crafted override must be ignored (and its parent
      // cleaned up) rather than accepted and chmodded to 0700.
      const outside = fs.mkdtempSync(
        path.join(process.cwd(), "klim1497-outside-"),
      );
      try {
        const expected = path.join(path.resolve(os.tmpdir()), "kervan-images");
        process.env.KERVAN_IMAGE_DIR = path.join(outside, "kervan-images");
        assert.equal(imageDir(), expected);
        assert.equal(fs.existsSync(path.join(outside, "kervan-images")), false);
      } finally {
        fs.rmSync(outside, { recursive: true, force: true });
      }
    },
  );

  it(
    "imageDir ignores an override whose existing ancestor symlinks outside os.tmpdir() (#1497)",
    { skip: isWin },
    () => {
      const outside = fs.mkdtempSync(
        path.join(process.cwd(), "klim1497-target-"),
      );
      try {
        const link = path.join(sandbox ?? os.tmpdir(), "link");
        fs.symlinkSync(outside, link, "dir");
        const expected = path.join(path.resolve(os.tmpdir()), "kervan-images");
        process.env.KERVAN_IMAGE_DIR = path.join(link, "kervan-images");
        assert.equal(imageDir(), expected);
      } finally {
        fs.rmSync(outside, { recursive: true, force: true });
      }
    },
  );

  it("saveBase64Image decodes base64 string data and writes binary content to file", () => {
    const rawContent = "Hello, Kervan image test!";
    const base64Data = Buffer.from(rawContent, "utf-8").toString("base64");
    const mediaType = "image/png";

    const savedPath = saveBase64Image(base64Data, mediaType);
    testFilesToClean.push(savedPath);

    assert.equal(fs.existsSync(savedPath), true);
    assert.ok(savedPath.startsWith(path.resolve(imageDir())));
    assert.ok(savedPath.endsWith(".png"));

    const writtenBuffer = fs.readFileSync(savedPath);
    assert.equal(writtenBuffer.toString("utf-8"), rawContent);
  });

  it("saveBase64Image writes files owner-only (0600) and resolves unpredictable names (#1497)", () => {
    const a = saveBase64Image(
      Buffer.from("one").toString("base64"),
      "image/png",
    );
    const b = saveBase64Image(
      Buffer.from("two").toString("base64"),
      "image/png",
    );
    testFilesToClean.push(a, b);
    // Two saves inside the same second must not collide on a predictable name.
    assert.notEqual(a, b);
    assert.match(path.basename(a), /^kervan-[0-9a-f-]{36}\.png$/);
    if (!isWin) {
      assert.equal(fs.statSync(a).mode & 0o777, 0o600);
      assert.equal(fs.statSync(b).mode & 0o777, 0o600);
      assert.equal(fs.statSync(imageDir()).mode & 0o777, 0o700);
    }
  });

  it(
    "ensureImageDir tightens a pre-existing permissive directory to 0700 (#1497)",
    { skip: isWin },
    () => {
      const dir = imageDir();
      fs.mkdirSync(dir, { recursive: true });
      fs.chmodSync(dir, 0o755);
      ensureImageDir();
      assert.equal(fs.statSync(dir).mode & 0o777, 0o700);
    },
  );

  it(
    "ensureImageDir refuses a symlinked image directory instead of following it (#1497)",
    { skip: isWin },
    () => {
      const target = path.join(sandbox ?? os.tmpdir(), "elsewhere");
      fs.mkdirSync(target, { recursive: true });
      fs.symlinkSync(target, imageDir(), "dir");
      assert.throws(() => ensureImageDir(), /not a plain directory/);
      assert.throws(
        () => saveBase64Image(Buffer.from("x").toString("base64"), "image/png"),
        /not a plain directory/,
      );
      // Nothing may be written through the symlink into the target.
      assert.deepEqual(fs.readdirSync(target), []);
    },
  );

  it(
    "ensureImageDir refuses an image path that is a regular file (#1497)",
    { skip: isWin },
    () => {
      fs.writeFileSync(imageDir(), "planted");
      assert.throws(() => ensureImageDir(), /not a plain directory/);
    },
  );

  it("saveBase64Image normalizes jpeg to jpg extension", () => {
    const base64Data = Buffer.from("fake jpeg payload").toString("base64");
    const savedPath = saveBase64Image(base64Data, "image/jpeg");
    testFilesToClean.push(savedPath);

    assert.ok(savedPath.endsWith(".jpg"));
  });

  it("saveBase64Image extracts custom extensions like webp and gif", () => {
    const base64Webp = saveBase64Image(
      Buffer.from("webp").toString("base64"),
      "image/webp",
    );
    testFilesToClean.push(base64Webp);
    assert.ok(base64Webp.endsWith(".webp"));

    const base64Gif = saveBase64Image(
      Buffer.from("gif").toString("base64"),
      "image/gif",
    );
    testFilesToClean.push(base64Gif);
    assert.ok(base64Gif.endsWith(".gif"));
  });

  it("saveBase64Image falls back to png when mediaType has no slash", () => {
    const savedPath = saveBase64Image(
      Buffer.from("fallback").toString("base64"),
      "invalidMediaType",
    );
    testFilesToClean.push(savedPath);

    assert.ok(savedPath.endsWith(".png"));
  });

  it("saveBase64Image never escapes IMAGE_DIR even with traversal-bearing mediaType", () => {
    // Regression: mediaType comes from model/API output; "../" segments used to
    // survive into the generated filename and escape the IMAGE_DIR join.
    const savedPath = saveBase64Image(
      Buffer.from("payload").toString("base64"),
      "image/../../kervan-evil",
    );
    testFilesToClean.push(savedPath);

    assert.ok(
      path.resolve(savedPath).startsWith(path.resolve(imageDir()) + path.sep),
    );
    assert.ok(savedPath.endsWith(".png"));
  });
});

describe("imageFileExt", () => {
  it("maps supported media types to their safe extensions", () => {
    assert.equal(imageFileExt("image/png"), "png");
    assert.equal(imageFileExt("image/jpeg"), "jpg");
    assert.equal(imageFileExt("image/gif"), "gif");
    assert.equal(imageFileExt("image/webp"), "webp");
  });

  it("normalizes case", () => {
    assert.equal(imageFileExt("image/PNG"), "png");
  });

  it("falls back to png for traversal-bearing or unknown media types", () => {
    assert.equal(imageFileExt("image/../../evil"), "png");
    assert.equal(imageFileExt("image/png/../../evil"), "png");
    assert.equal(imageFileExt("image/"), "png");
    assert.equal(imageFileExt("application/pdf"), "png");
    assert.equal(imageFileExt(""), "png");
  });
});
