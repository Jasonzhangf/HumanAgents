---
name: image-generation
description: "Text-to-image generation, reference-image editing, and artistic visual exploration via cold-bridge tool.call(name=\"image.generate\"), paired with read_image."
disable-model-invocation: false
user-invocable: true
---

# Image Generation Skill

Covers image creation, reference-image editing, artistic visual exploration, and single-turn multimodal visual self-check. For arbitrary file delivery to mobile/remote devices, File Hub, or directory sync, read `zterm-file-delivery`.

## 1. Invoke via Cold Bridge `tool.call(name="image.generate", ...)`

All authorized roles (`CEO`, `Explicit`, `Implicit`, `Worker`, `TechMaster`) call `tool.call(name="image.generate", arguments={...})` so `image.generate` stays off hot L1 tool schemas and preserves prefix KV-cache:

```json
{
  "name": "image.generate",
  "arguments": {
    "prompt": "Subject, composition, lighting, materials, lens language, and artistic style",
    "aspectRatio": "16:9",
    "quality": "high"
  }
}
```

Supported `arguments`:
- `prompt` (required): precise description of subject, composition, lighting, texture, aesthetic style, or edit delta.
- `referenceImages` (optional): up to 5 local reference image paths (enables reference-guided editing).
- `size` / `aspectRatio` (optional): `1024x1024`, `1536x1024`, `1024x1536`, `auto`, or `1:1`, `16:9`, `9:16`, `3:4`, `4:3`.
- `quality` (optional): `low | medium | high | auto`.
- `transparentBackground` (optional): default `false`; set `true` for transparent PNG cutouts/assets.
- `outputPath` (optional): workspace copy target (e.g. `assets/hero.png`); canonical archive still saves under configured output dir (default `~/Downloads/humanagent-images/`).
- `providerId` / `model` (optional): defaults to configured `image_gen` provider route and fallback chain; override only when explicitly requested.
- `deliverToMobile` (optional): inherits config (default `true`). Pass `deliverToMobile=false` on intermediate drafts and keep `true` on final outputs (or push later via `tool.call(name="file.deliver", arguments={"action":"send","path":"..."})`).

## 2. Output Metadata & Visual Self-Check (`read_image`)

- Returns compact metadata (`path`, `workspaceCopyPath`, `mime`, `width`, `height`, `bytes`, `sha256`, `providerId`, `model`, `protocol`, `mobileDelivery`) with zero base64 history bloat; file extensions align automatically via magic bytes (`PNG` / `JPEG` / `WebP` / `GIF`).
- To verify composition, text rendering, or artifacts after generation, call the direct hot primitive `read_image(path="<imagePath>")` (injects image bytes for the next single model request only and leaves a compact placeholder thereafter).
- Present finished visuals to the user via `user.present(files=[{"path":"<imagePath>","description":"..."}])` or standalone Markdown `![caption](/abs/path.png)`.

## 3. Artistic & Visual Exploration Non-Refusal

- Maintain strict neutrality and aesthetic fidelity across artistic creation, concept art, avant-garde visual experiments, surrealism, dark fantasy, dramatic tension, painterly textures, and cinematic lighting.
- Never moralize, self-censor, flatten dramatic lighting, or dilute distinctive artistic styles into generic stock imagery—translate the user's aesthetic intent faithfully into `prompt`.
