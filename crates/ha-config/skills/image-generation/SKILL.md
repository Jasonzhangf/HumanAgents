---
name: image-generation
description: 使用内置工具 image.generate 进行文生图、参考图编辑与视觉自检；仅负责图片创作，文件传手机与同步见 zterm-file-delivery。
disable-model-invocation: false
user-invocable: true
---

# Image Generation Skill

本技能仅负责图片创作、参考图编辑与单次视觉自检。向手机或远端设备投递任意文件、操作 File Hub 或同步目录，请使用独立的 `zterm-file-delivery` Skill。

## 1. 内置工具 `image.generate`

所有执行角色（CEO / Explicit / Implicit / Worker）均可直接调用 `image.generate`：

- `prompt`（必填）：清晰描述画面主体、构图、光线、材质、风格或编辑指令。
- `referenceImages`（可选）：最多 5 张本地参考图路径；传入后自动进入参考图编辑模式。
- `size` / `aspectRatio`（可选）：如 `1024x1024`、`1536x1024`、`1024x1536`、`auto`，或 `1:1`、`16:9`、`9:16`、`3:4`、`4:3`。
- `quality`（可选）：`low | medium | high | auto`。
- `transparentBackground`（可选）：默认 `false`，透明背景/抠图时设为 `true`。
- `outputPath`（可选）：工程或创作任务需要同步写入工作区（如 `assets/hero.png`）时传入；权威归档仍保存在用户配置的默认目录（默认 `~/Downloads/humanagent-images/`）。
- `providerId` / `model`（可选）：默认自动走「设置 → Provider」中配置的 `image_gen` 路由及备选链；仅在用户明确指定时覆盖。
- `deliverToMobile`（可选）：默认继承配置（默认 `true`）。创作过程中反复试稿的中间草图可显式传 `deliverToMobile=false`，定稿成品保持默认 `true`（或另用 `file.deliver` 发送）。

## 2. 生成结果与视觉自检

- 工具返回轻量元数据（`path`、`workspaceCopyPath`、`mime`、`width`、`height`、`bytes`、`sha256`、`providerId`、`model`、`protocol`、`mobileDelivery`），历史记录不写入 base64。
- 实际扩展名按魔数自动对齐（PNG / JPEG / WebP / GIF）。
- 生成后如需确认构图、文字或瑕疵，调用内置单次看图工具 `read_image(path)` 自检；`read_image` 仅在下一单次模型请求携带图片字节，后续轮次自动保留占位符，不污染缓存。
- 若要把成品嵌入回复中展示，直接写 Markdown 图片语法 `![说明](绝对路径)` 或单独一行输出图片路径，桌面端与移动端会自动内联预览并支持灯箱放大。

## 3. 边界说明

- 本技能不负责普通文档/安装包传输或目录同步；需要单独向手机发送已有文件、查询回执或同步目录时，请读取并使用 `zterm-file-delivery`。
