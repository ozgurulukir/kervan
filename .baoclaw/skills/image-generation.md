---
name: image-generation
description: Generate and edit images using the native ImageGenTool or the CogView-4 API. Triggered when the user asks to create, draw, design, or edit pictures, illustrations, or posters.
---

# Image Generation with CogView-4

This skill teaches the agent how to create and edit images using either BaoClaw's native built-in tools or standalone Node.js API automation.

---

## 1. Core Principles

1. **Native Built-in Tool First**: In a running BaoClaw daemon session, prefer calling the built-in `ImageGenTool` (or aliases `generate_image`, `image_generate`).
2. **Standalone Script Fallback**: In headless scripts or external environments, execute via a self-contained Node.js script. Node.js is available on the host without Docker sandbox friction.
3. **Local File Persistence**: Generated images must always be downloaded and saved to the current working directory, returning a concrete local file path rather than an ephemeral URL.
4. **Single-Pass Execution**: Author the generation and download flow into a single script file to complete the entire pipeline in one step.

---

## 2. One-Shot Node.js Script Template

When running via script, write the following template to `/tmp/cogview-gen.js` and execute with `node /tmp/cogview-gen.js`:

```javascript
const https = require("https");
const fs = require("fs");
const path = require("path");

// Configuration
const PROMPT = "Detailed prompt describing the image";
const SIZE = "1024x1024"; // Options: 1024x1024, 1024x768, 768x1024
const OUT_DIR = process.cwd();
const OUT_FILE = path.join(OUT_DIR, "generated-image.png");

// Step 1: Call CogView-4 API
const reqBody = JSON.stringify({
  model: "cogview-4-250304",
  prompt: PROMPT,
  size: SIZE,
});

const req = https.request(
  {
    hostname: "open.bigmodel.cn",
    path: "/api/paas/v4/images/generations",
    method: "POST",
    headers: {
      Authorization: "Bearer " + process.env.ZHIPU_API_KEY,
      "Content-Type": "application/json",
      "Content-Length": Buffer.byteLength(reqBody),
    },
  },
  (res) => {
    let body = "";
    res.on("data", (chunk) => (body += chunk));
    res.on("end", () => {
      const r = JSON.parse(body);
      if (r.error) {
        console.error("API Error:", r.error.message);
        process.exit(1);
      }
      if (!r.data || !r.data[0] || !r.data[0].url) {
        console.error("No image URL returned:", body);
        process.exit(1);
      }

      const imgUrl = r.data[0].url;
      console.log("Image URL:", imgUrl);

      // Step 2: Download image to local file
      https.get(imgUrl, (imgRes) => {
        if (
          imgRes.statusCode >= 300 &&
          imgRes.statusCode < 400 &&
          imgRes.headers.location
        ) {
          https.get(imgRes.headers.location, download);
        } else {
          download(imgRes);
        }

        function download(dRes) {
          const ws = fs.createWriteStream(OUT_FILE);
          dRes.pipe(ws);
          ws.on("finish", () => {
            const size = fs.statSync(OUT_FILE).size;
            console.log(
              "Saved to:",
              OUT_FILE,
              "(" + (size / 1024).toFixed(1) + " KB)",
            );
          });
        }
      });
    });
  },
);

req.on("error", (e) => {
  console.error("Request failed:", e.message);
  process.exit(1);
});

req.write(reqBody);
req.end();
```

---

## 3. Operational Workflow

When the user requests an image:

### Step 1: Construct the Prompt

Incorporate the five essential dimensions:

- **Subject**: Main character, object, or architecture.
- **Style**: Realistic photography, watercolor, 3D render, anime, cyberpunk concept art.
- **Composition**: Wide shot, macro close-up, rule-of-thirds, dynamic angle.
- **Lighting**: Cinematic rim light, volumetric fog, golden hour sun, studio softbox.
- **Atmosphere**: Serene, mysterious, futuristic, moody.

### Step 2: Execute Generation

Invoke `ImageGenTool` with the prompt or execute the Node.js script.

### Step 3: Inform the User

Return the confirmation with the local file path:
`Image generated and saved: {cwd}/generated-image.png (xxx KB)`

---

## 4. Supported Dimensions

| Dimension   | Aspect Ratio    | Best For                                            |
| :---------- | :-------------- | :-------------------------------------------------- |
| `1024x1024` | 1:1 (Square)    | Avatars, icons, balanced compositions (Default)     |
| `1024x768`  | 4:3 (Landscape) | Scenery, landscapes, presentation slides, banners   |
| `768x1024`  | 3:4 (Portrait)  | Mobile wallpapers, book covers, character portraits |

---

## 5. Two-Step Image Editing Workflow

When editing an existing image:

1. **Comprehend Original**: Inspect the original image with a vision-capable model to obtain a detailed structural description.
2. **Re-generate**: Combine the original description with the user's delta modification instruction into the new generation prompt.

---

## 6. Built-in Tools Reference

BaoClaw provides native Rust implementations of these tools:

- `baoclaw-core/src/tools/builtins/image_gen_tool.rs`: `ImageGenTool` (text-to-image).
- `baoclaw-core/src/tools/builtins/image_edit_tool.rs`: `ImageEditTool` (vision comprehension + text-to-image).
