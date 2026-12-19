# Response arrival acceptance

After `npm ci`, run `python3 scripts/arrival/check.py` with Python Playwright and
sandbox-capable Chromium installed. The runner starts a loopback Vite server,
mounts Council with in-memory conversations, and closes each browser context
after sampling. No Tauri backend or model is involved.

Check project and worker chats at 1280 × 800 with short and long replies and
with a reader scrolled up. The behavior from `99187fd` should hold through
completion and refresh. The script exits unsuccessfully for missing, duplicated
or incomplete replies, draft loss, or movement over one CSS pixel.

* `composerPx` tracks position and size of the composer and textarea.
* `anchorPx` tracks the same history row while reading older messages.
* `growthPx` tracks the first line once the long reply fills the viewport.
* `textPx` and `boxPx` compare the live first line and reply box (origin and
  width) with each frame during finalization. The box may grow vertically to
  fit actions. In the reading case the reply itself is offscreen.

Zero for an inapplicable measurement means no samples for that metric.
Rerun after integrating the separate arrival fix. Native WebKit layout
still needs verification before release.
