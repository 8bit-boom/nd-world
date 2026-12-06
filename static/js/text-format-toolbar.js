"use strict";
// Shared formatting toolbar for markdown-authored textareas (entity/rules
// bodies, character notes/backstory, private notes) and the plain-text board
// note body. Any <textarea data-fmt> on the page gets a toolbar inserted
// before it; clicking a button wraps the current selection in the matching
// syntax. Rendering of that syntax into HTML happens server-side in
// app/rendering.py (render_md/_apply_inline_styles) for markdown fields —
// ndFmtRenderInline() below is a client-side mirror of just the [color=]/
// [mark]/[u] + bold/italic/strike subset, used only where there's no server
// round trip to render against (the investigation board's node body).
//
// The media button/drag-drop/paste all insert plain ![alt](url) markdown
// for image, audio, AND video — a size change or an audio/video attachment
// is layered on by putting a marker in markdown's own optional title slot
// (![alt](url "TITLE")) rather than a non-standard syntax: "audio"/"video"
// for those two, "size:NN" (a percent, 10-300) for a resized image. See
// app/rendering.py's _transform_media_tags for the server-side match of
// this same logic.
//
// Keep the color allowlist and tag regexes here in sync with
// app/rendering.py's _COLOR_NAMES/_HEX_COLOR_RE/_COLOR_TAG_RE/_MARK_TAG_RE/
// _U_TAG_RE/_SPOILER_TAG_RE, and the size/audio/video title markers in sync
// with app/rendering.py's _SIZE_TITLE_RE/"audio"/"video" — they must accept
// exactly the same syntax.
//
// [gmonly] is NOT mirrored in ndFmtRenderInline below: unlike [spoiler]
// (visible-to-everyone, just click-to-reveal), [gmonly] is a real
// access-control boundary enforced server-side (app/rendering.py's
// strip_gm_only, called on entity/note text before it ever reaches a
// non-GM viewer or RAG). The board note body ndFmtRenderInline renders has
// no such server-side pass to strip it against, so [gmonly] is only wired
// into the toolbar button (which just inserts the tag) here, not into any
// client-only render path.

const NDFMT_AV_TITLES = new Set(["audio", "video"]);
const NDFMT_SIZE_TITLE_RE = /^size:(\d{1,3})$/;
const NDFMT_MIN_SIZE_PCT = 10;
// What a freshly uploaded/pasted/dropped image is sized to (a percent).
const NDFMT_DEFAULT_IMAGE_PCT = 30;
const NDFMT_MAX_SIZE_PCT = 300;
const NDFMT_RESIZE_PCTS = [50, 75, 100, 150, 200];

const NDFMT_COLORS = [
  { name: "Red", value: "#ff5555" },
  { name: "Orange", value: "#ff9944" },
  { name: "Yellow", value: "#ffdd33" },
  { name: "Green", value: "#55ff88" },
  { name: "Cyan", value: "#33e6ff" },
  { name: "Blue", value: "#5599ff" },
  { name: "Purple", value: "#bb66ff" },
  { name: "Pink", value: "#ff66bb" },
];

const NDFMT_COLOR_NAMES = new Set([
  "red", "orange", "yellow", "green", "cyan", "blue", "purple", "pink",
  "white", "black", "gray", "grey", "magenta", "lime", "teal", "gold",
  "silver", "brown", "crimson", "violet", "indigo", "salmon", "coral",
]);
const NDFMT_HEX_RE = /^#(?:[0-9a-fA-F]{3}){1,2}$/;

function ndFmtSafeColor(raw) {
  const v = (raw || "").trim();
  if (NDFMT_HEX_RE.test(v)) return v;
  if (NDFMT_COLOR_NAMES.has(v.toLowerCase())) return v.toLowerCase();
  return null;
}

function ndFmtEscapeHtml(s) {
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

function ndFmtEscapeAttr(s) {
  return ndFmtEscapeHtml(s).replace(/"/g, "&quot;");
}

// Only a same-origin upload path or a plain http(s) URL — never javascript:
// or any other scheme — can end up in a src="..." attribute here. Used for
// every media type (image/audio/video), not just images.
function ndFmtSafeImageUrl(raw) {
  const v = (raw || "").trim();
  if (v.startsWith("/uploads/") || /^https?:\/\//i.test(v)) return v;
  return null;
}

// Client-side render of the inline-formatting subset only (no headings,
// lists, tables — those are markdown2's job server-side). Used for the board
// note card body, which has no server render pass. Images/audio/video are
// included (but not full link syntax) since the toolbar's media button
// writes ![]() here same as everywhere else data-fmt appears — see the
// module header comment for the title-slot marker convention this mirrors
// from app/rendering.py's _transform_media_tags.
function ndFmtRenderInline(text) {
  let html = ndFmtEscapeHtml(text || "");
  html = html.replace(/!\[([^\]]{0,300})\]\(([^)\s]{1,2000})(?:\s+"([^"]{0,20})")?\)/g, (_, alt, url, title) => {
    const safeUrl = ndFmtSafeImageUrl(url);
    if (!safeUrl) return "";
    const esc = ndFmtEscapeAttr(safeUrl);
    if (title === "audio") return `<audio controls preload="metadata" src="${esc}"></audio>`;
    if (title === "video") return `<video controls preload="metadata" src="${esc}" style="max-width:100%"></video>`;
    const sizeMatch = title && NDFMT_SIZE_TITLE_RE.exec(title);
    const style = sizeMatch
      ? `width:${Math.max(NDFMT_MIN_SIZE_PCT, Math.min(NDFMT_MAX_SIZE_PCT, parseInt(sizeMatch[1], 10)))}%;border-radius:4px;margin:.3em 0;display:block`
      : "max-width:100%;border-radius:4px;margin:.3em 0;display:block";
    return `<img src="${esc}" alt="${ndFmtEscapeAttr(alt)}" style="${style}">`;
  });
  html = html.replace(/\*\*(.+?)\*\*/gs, "<strong>$1</strong>");
  html = html.replace(/\*(.+?)\*/gs, "<em>$1</em>");
  html = html.replace(/~~(.+?)~~/gs, "<del>$1</del>");
  html = html.replace(/\[u\](.*?)\[\/u\]/gs, "<u>$1</u>");
  html = html.replace(/\[color=([^\]]{1,20})\](.*?)\[\/color\]/gs, (_, color, inner) => {
    const c = ndFmtSafeColor(color);
    return c ? `<span style="color:${c}">${inner}</span>` : inner;
  });
  html = html.replace(/\[mark(?:=([^\]]{1,20}))?\](.*?)\[\/mark\]/gs, (_, color, inner) => {
    const c = color ? ndFmtSafeColor(color) : null;
    return c ? `<mark style="background-color:${c}">${inner}</mark>` : `<mark>${inner}</mark>`;
  });
  html = html.replace(/\[spoiler\](.*?)\[\/spoiler\]/gs,
    '<span class="spoiler-text" data-spoiler tabindex="0" role="button" aria-label="Spoiler — click to reveal">$1</span>');
  return html.replace(/\n/g, "<br>");
}

function ndFmtWrapSelection(ta, before, after) {
  const start = ta.selectionStart, end = ta.selectionEnd;
  const val = ta.value;
  const selected = val.slice(start, end) || "text";
  ta.value = val.slice(0, start) + before + selected + after + val.slice(end);
  ta.focus();
  ta.selectionStart = start + before.length;
  ta.selectionEnd = start + before.length + selected.length;
  ta.dispatchEvent(new Event("input", { bubbles: true }));
}

// Uploads through /api/upload-media — image, audio, or video (app/main.py's
// save_upload_media: an image converts to the world's configured format and
// gets a thumbnail same as before this fn accepted anything else; audio/
// video are saved as-is, see uploads.save_inline_av). Markdown media syntax
// is already rendered server-side (app/rendering.py's render_md has no
// special-casing to disable it) and already special-cased for stripping in
// card summaries (strip_md), so this button is purely a convenience for
// getting a file onto disk and its URL into the textarea — nothing new to
// teach the renderer.
//
// Shared by the toolbar button (one file, alt text pulled from the current
// selection), drag-and-drop (one or more files, dropped in sequence at
// `pos` — see ndFmtSetupDragDrop below), and clipboard paste (ndFmtSetupPaste).
// Returns the cursor position immediately after the inserted markdown, so a
// caller inserting several files in a row knows where to place the next one.
async function ndFmtUploadOneImage(ta, file, start, end, alt) {
  const placeholder = `![Uploading ${file.name}…]()`;
  ta.value = ta.value.slice(0, start) + placeholder + ta.value.slice(end);
  ta.dispatchEvent(new Event("input", { bubbles: true }));
  const fd = new FormData();
  fd.append("file", file);
  // Which endpoint to POST to is per-textarea (data-fmt-upload-media) —
  // entity/rules/board/private-note bodies are GM-only pages so the default
  // GM-only /api/upload-media is fine, but the character backstory/notes
  // fields are player-writable and need the player-safe
  // /api/characters/upload-media instead (see characters.py).
  const endpoint = ta.dataset.fmtUploadMedia || "/api/upload-media";
  let endPos = start + placeholder.length;
  try {
    const res = await fetch(endpoint, { method: "POST", body: fd });
    if (!res.ok) throw new Error((await res.text()) || `HTTP ${res.status}`);
    const data = await res.json();
    const at = ta.value.indexOf(placeholder);
    // Audio/video get their kind as the title marker; a NEW image starts small
    // (NDFMT_DEFAULT_IMAGE_PCT of the text width - resize it from the toolbar,
    // 100% clears the marker). Images already in saved text have no marker and
    // keep rendering at full width.
    const title = data.kind === "audio" || data.kind === "video"
      ? ` "${data.kind}"`
      : ` "size:${NDFMT_DEFAULT_IMAGE_PCT}"`;
    const markdown = `![${alt}](${data.url}${title})`;
    if (at !== -1) {
      ta.value = ta.value.slice(0, at) + markdown + ta.value.slice(at + placeholder.length);
      endPos = at + markdown.length;
      ta.selectionStart = ta.selectionEnd = endPos;
    }
  } catch (e) {
    const at = ta.value.indexOf(placeholder);
    if (at !== -1) {
      ta.value = ta.value.slice(0, at) + ta.value.slice(at + placeholder.length);
      endPos = at;
    }
    alert("Upload failed: " + e.message);
  } finally {
    ta.focus();
    ta.dispatchEvent(new Event("input", { bubbles: true }));
  }
  return endPos;
}

function ndFmtInsertImage(ta, btn) {
  const input = document.createElement("input");
  input.type = "file";
  input.accept = "image/*,audio/*,video/*";
  input.style.display = "none";
  document.body.appendChild(input);
  input.addEventListener("change", async () => {
    const file = input.files[0];
    input.remove();
    if (!file) return;
    const start = ta.selectionStart, end = ta.selectionEnd;
    const alt = ta.value.slice(start, end).trim();
    btn.disabled = true;
    try {
      await ndFmtUploadOneImage(ta, file, start, end, alt);
    } finally {
      btn.disabled = false;
    }
  });
  input.click();
}

// Loads a local .md file's text straight into the textarea — read entirely
// client-side via FileReader, never uploaded anywhere (unlike the image
// button above, there's no server round trip: markdown text just becomes
// the field's value). Replacing rather than inserting-at-cursor matches
// what "import a file" means for a notes field — this IS the note, not a
// snippet to weave into existing text — so a non-empty textarea gets a
// confirm() first to guard against silently discarding a draft in
// progress, same instinct as this app's other destructive-action confirms
// (album delete, image-remove, etc.). Shared by both the toolbar button
// (ndFmtImportMdFile below) and drag-and-drop (ndFmtHandleDroppedFiles).
function ndFmtLoadMdFileIntoTextarea(ta, file) {
  return new Promise((resolve) => {
    if (ta.value.trim() && !confirm(`Replace the current text with the contents of "${file.name}"?`)) {
      resolve(false);
      return;
    }
    const reader = new FileReader();
    reader.onload = () => {
      ta.value = String(reader.result || "");
      ta.focus();
      ta.selectionStart = ta.selectionEnd = ta.value.length;
      ta.dispatchEvent(new Event("input", { bubbles: true }));
      resolve(true);
    };
    reader.onerror = () => {
      alert("Couldn't read that file.");
      resolve(false);
    };
    reader.readAsText(file);
  });
}

function ndFmtImportMdFile(ta, btn) {
  const input = document.createElement("input");
  input.type = "file";
  input.accept = ".md,.markdown,text/markdown,text/plain";
  input.style.display = "none";
  document.body.appendChild(input);
  input.addEventListener("change", async () => {
    const file = input.files[0];
    input.remove();
    if (!file) return;
    btn.disabled = true;
    await ndFmtLoadMdFileIntoTextarea(ta, file);
    btn.disabled = false;
  });
  input.click();
}

// Drag a file (or several) from the desktop straight onto the textarea.
// Native <textarea> content has no DOM text nodes for the drop event's
// coordinates to resolve against, so — same as every plain-textarea
// drag-drop implementation — this inserts at the current cursor position
// rather than trying to land exactly under the pointer; multiple files
// drop in sequence, one upload at a time, each starting where the last one
// left off. Only intercepts drags that actually carry files, so it never
// interferes with this app's other drag-and-drop (e.g. dragging a nav tab
// onto the home page's Quick Links, which carries plain-text data instead).
function ndFmtHasFiles(dt) {
  return !!dt && Array.from(dt.types || []).includes("Files");
}

// File.type is unreliable for .md (many OSes report "" rather than
// text/markdown), so the extension is checked first and the MIME type only
// as a fallback — same two ways the button's <input accept> already matches.
function ndFmtIsMarkdownFile(file) {
  const name = (file.name || "").toLowerCase();
  if (name.endsWith(".md") || name.endsWith(".markdown") || name.endsWith(".txt")) return true;
  return file.type === "text/markdown" || file.type === "text/plain";
}

async function ndFmtHandleDroppedFiles(ta, fileList) {
  const files = Array.from(fileList || []);
  // A dropped .md/.txt file means "import", not "insert" — same one-file,
  // replace-with-confirm behavior as the toolbar button. Takes priority over
  // any images in the same drop rather than mixing both actions from one drop.
  const mdFile = files.find(ndFmtIsMarkdownFile);
  if (mdFile) {
    await ndFmtLoadMdFileIntoTextarea(ta, mdFile);
    return;
  }
  const media = files.filter((f) => f.type && /^(image|audio|video)\//.test(f.type));
  if (!media.length) return;
  let pos = ta.selectionStart;
  for (const file of media) {
    pos = await ndFmtUploadOneImage(ta, file, pos, pos, "");
    if (media.length > 1) {
      ta.value = ta.value.slice(0, pos) + "\n" + ta.value.slice(pos);
      pos += 1;
      ta.selectionStart = ta.selectionEnd = pos;
    }
  }
}

// Ctrl+V/Cmd+V of a screenshot (the common case), or any image/audio/video
// the OS clipboard exposes as a real File (some file managers put one on
// the clipboard for "Copy" on a file) — same upload-and-insert path drag-
// and-drop uses above. Only preventDefault() when a matching file was
// actually found, so an ordinary text paste (including one that happens to
// carry a URL/plain string alongside non-file clipboard data) is completely
// unaffected.
function ndFmtSetupPaste(ta) {
  ta.addEventListener("paste", (e) => {
    const items = Array.from((e.clipboardData && e.clipboardData.items) || []);
    const all = items.filter((it) => it.kind === "file").map((it) => it.getAsFile()).filter(Boolean);
    // A copied .md / .markdown / .txt file (Ctrl+C on it in the file manager): its text goes in at the cursor
    const docs = all.filter((f) => [".md", ".markdown", ".txt"].some((x) => (f.name || "").toLowerCase().endsWith(x)) || f.type === "text/markdown");
    if (docs.length) {
      e.preventDefault();
      Promise.all(docs.map((f) => f.text())).then((texts) => {
        const text = texts.join("\n\n");
        ta.focus();
        ta.setRangeText(text, ta.selectionStart, ta.selectionEnd, "end");
        ta.dispatchEvent(new Event("input", { bubbles: true }));
      }).catch(() => alert("Couldn't read that file."));
      return;
    }
    const files = all.filter((f) => ["image/", "audio/", "video/"].some((p) => (f.type || "").startsWith(p)));
    if (!files.length) return;
    e.preventDefault();
    (async () => {
      let pos = ta.selectionStart, end = ta.selectionEnd;
      for (const file of files) {
        pos = await ndFmtUploadOneImage(ta, file, pos, end, "");
        end = pos;
        if (files.length > 1) {
          ta.value = ta.value.slice(0, pos) + "\n" + ta.value.slice(pos);
          pos += 1;
          end = pos;
          ta.selectionStart = ta.selectionEnd = pos;
        }
      }
    })();
  });
}

function ndFmtSetupDragDrop(ta) {
  ta.addEventListener("dragover", (e) => {
    if (!ndFmtHasFiles(e.dataTransfer)) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = "copy";
    ta.classList.add("fmt-drag-over");
  });
  ta.addEventListener("dragleave", () => ta.classList.remove("fmt-drag-over"));
  ta.addEventListener("drop", (e) => {
    if (!ndFmtHasFiles(e.dataTransfer)) return;
    e.preventDefault();
    ta.classList.remove("fmt-drag-over");
    ndFmtHandleDroppedFiles(ta, e.dataTransfer.files);
  });
}

// A drop that misses the (usually short) textarea and lands elsewhere on
// the page would otherwise make the browser navigate away and open the
// image file directly, discarding whatever the GM was mid-editing. Only
// suppressed for actual file drags — the app's own text/plain drag payloads
// (nav-tab-onto-Quick-Links, etc.) are untouched.
//
// Excludes drops landing directly on a plain <input type=file> (e.g. the
// entity form's portrait upload, which has no drag-drop handling of its
// own) — the browser's native default action for that case is exactly
// "populate the input with the dropped file", not a page navigation, so
// preventDefault() here would silently break it instead of protecting
// anything.
function ndFmtIsFileInputTarget(target) {
  return !!(target && target.closest && target.closest('input[type="file"]'));
}
document.addEventListener("dragover", (e) => {
  if (ndFmtHasFiles(e.dataTransfer) && !ndFmtIsFileInputTarget(e.target)) e.preventDefault();
});
document.addEventListener("drop", (e) => {
  if (ndFmtHasFiles(e.dataTransfer) && !ndFmtIsFileInputTarget(e.target)) e.preventDefault();
});

// Matches every ![alt](url ["title"]) occurrence in the textarea — used
// both to find the one under the cursor (ndFmtFindImageRefAtCursor) and,
// via ndFmtParseImageRef, to pull it back apart once found.
const NDFMT_IMAGE_REF_RE = /!\[[^\]]{0,300}\]\([^)\s]{1,2000}(?:\s+"[^"]{0,20}")?\)/g;

// Resize has no selection UI of its own — the user either just inserted an
// image (cursor lands immediately after it, which this range check treats
// as "inside" via the <= end comparison) or clicked into an existing
// reference earlier in the text. Scanning for the occurrence whose range
// contains the cursor avoids requiring an exact manual selection first.
function ndFmtFindImageRefAtCursor(ta) {
  const val = ta.value;
  const pos = ta.selectionStart;
  NDFMT_IMAGE_REF_RE.lastIndex = 0;
  let m;
  while ((m = NDFMT_IMAGE_REF_RE.exec(val))) {
    const end = m.index + m[0].length;
    if (m.index <= pos && pos <= end) return { start: m.index, end, text: m[0] };
    if (m.index > pos) break;
  }
  return null;
}

function ndFmtParseImageRef(text) {
  const m = /^!\[([^\]]*)\]\(([^)\s]*)(?:\s+"([^"]*)")?\)$/.exec(text);
  if (!m) return null;
  return { alt: m[1], url: m[2], title: m[3] || "" };
}

// Rewrites the image reference at the cursor with a new size percentage
// (100% removes the title marker entirely, restoring the plain ![alt](url)
// shape a never-resized image already has) and re-selects the rewritten
// text so a second resize click can immediately target the same image.
function ndFmtSetImageSize(ta, pct) {
  const ref = ndFmtFindImageRefAtCursor(ta);
  if (!ref) {
    alert("Click inside an image reference in the text first, then choose a size.");
    return;
  }
  const parsed = ndFmtParseImageRef(ref.text);
  if (!parsed || NDFMT_AV_TITLES.has(parsed.title)) {
    alert("That isn't a resizable image (it may be an audio/video attachment).");
    return;
  }
  const title = pct === 100 ? "" : ` "size:${pct}"`;
  const rebuilt = `![${parsed.alt}](${parsed.url}${title})`;
  ta.value = ta.value.slice(0, ref.start) + rebuilt + ta.value.slice(ref.end);
  ta.focus();
  ta.selectionStart = ref.start;
  ta.selectionEnd = ref.start + rebuilt.length;
  ta.dispatchEvent(new Event("input", { bubbles: true }));
}

// ── Live thumbnail preview + drag-resize, below the textarea ───────────────
// A raw ![]() reference is unreadable text with no visual feedback, so a
// note/body with several images pasted in back-to-back (no separating text)
// is impossible to tell apart or resize by cursor position alone. This
// mirrors every image reference in the field as a small thumbnail with its
// own corner-drag handles, updating the SAME size:NN title-marker
// convention as ndFmtSetImageSize above but targeted at a specific match's
// [start,end) span rather than the cursor — see ndFmtImageMatches.
//
// Each thumbnail's own wrapping <span> is deliberately given NO explicit
// width (just display:inline-block + position:relative) and the <img>
// inside it is sized in PIXELS, never a percentage — a percentage would
// resolve against this auto-width wrapper's own box, which is exactly the
// circular shrink-to-fit sizing hazard described where the toolbar's own
// resize handles are built for the *rendered* page (see
// entities/detail.html's note-image resize script). Pixels sidestep that
// entirely: the wrapper just shrinks to hug whatever pixel width the image
// ends up at, so the corner handles (plain CSS, anchored to the wrapper's
// own corners) are always correctly placed with no JS position bookkeeping.
const NDFMT_PREVIEW_BASE_PX = 160; // maps size:100 to this many preview pixels
const NDFMT_PREVIEW_MIN_PX = 40;
const NDFMT_PREVIEW_MAX_PX = 260;

// Every ![]() occurrence in the field, in order, each with its exact
// [start,end) span in `text` — used both to render one preview thumbnail
// per image and, on that thumbnail's own resize, to rewrite precisely that
// occurrence (by span, not by URL — so two references to the same image
// resize independently, unlike the rendered-page version which can't
// address a specific occurrence since it only has the <img> it was clicked
// on, not the textarea's raw source).
function ndFmtImageMatches(text) {
  const out = [];
  NDFMT_IMAGE_REF_RE.lastIndex = 0;
  let m;
  while ((m = NDFMT_IMAGE_REF_RE.exec(text))) {
    const parsed = ndFmtParseImageRef(m[0]);
    if (parsed) out.push({ start: m.index, end: m.index + m[0].length, parsed });
  }
  return out;
}

function ndFmtRefreshPreview(ta, preview) {
  const matches = ndFmtImageMatches(ta.value).filter(
    (m) => !NDFMT_AV_TITLES.has(m.parsed.title) && ndFmtSafeImageUrl(m.parsed.url)
  );
  preview.innerHTML = "";
  preview.classList.toggle("fmt-preview-empty", matches.length === 0);
  matches.forEach((match) => {
    const item = document.createElement("span");
    item.className = "fmt-preview-item";
    const img = document.createElement("img");
    img.src = ndFmtSafeImageUrl(match.parsed.url);
    img.alt = match.parsed.alt || "";
    const sizeMatch = match.parsed.title && NDFMT_SIZE_TITLE_RE.exec(match.parsed.title);
    const pct = sizeMatch
      ? Math.max(NDFMT_MIN_SIZE_PCT, Math.min(NDFMT_MAX_SIZE_PCT, parseInt(sizeMatch[1], 10)))
      : 100;
    const startPx = Math.max(NDFMT_PREVIEW_MIN_PX, Math.min(NDFMT_PREVIEW_MAX_PX, NDFMT_PREVIEW_BASE_PX * pct / 100));
    img.style.width = startPx + "px";
    item.appendChild(img);

    ["nw", "ne", "sw", "se"].forEach((corner) => {
      const handle = document.createElement("span");
      handle.className = "fmt-preview-handle fmt-preview-handle-" + corner;
      handle.title = "Drag to resize";
      item.appendChild(handle);
      const growsRight = corner === "ne" || corner === "se";
      handle.addEventListener("pointerdown", (e) => {
        e.preventDefault();
        handle.setPointerCapture(e.pointerId);
        const startX = e.clientX;
        const dragStartWidth = img.getBoundingClientRect().width;

        function onMove(ev) {
          const delta = growsRight ? ev.clientX - startX : startX - ev.clientX;
          const px = Math.max(NDFMT_PREVIEW_MIN_PX, Math.min(NDFMT_PREVIEW_MAX_PX, dragStartWidth + delta));
          img.style.width = px + "px";
        }
        function onUp() {
          handle.removeEventListener("pointermove", onMove);
          const finalPx = img.getBoundingClientRect().width;
          let newPct = Math.round((finalPx / NDFMT_PREVIEW_BASE_PX) * 100);
          newPct = Math.max(NDFMT_MIN_SIZE_PCT, Math.min(NDFMT_MAX_SIZE_PCT, newPct));
          const title = newPct === 100 ? "" : ` "size:${newPct}"`;
          const rebuilt = `![${match.parsed.alt}](${match.parsed.url}${title})`;
          ta.value = ta.value.slice(0, match.start) + rebuilt + ta.value.slice(match.end);
          ta.dispatchEvent(new Event("input", { bubbles: true }));
          ndFmtRefreshPreview(ta, preview);
        }
        handle.addEventListener("pointermove", onMove);
        handle.addEventListener("pointerup", onUp, { once: true });
      });
    });

    preview.appendChild(item);
  });
}

function ndFmtButton(label, title, onClick) {
  const b = document.createElement("button");
  b.type = "button";
  b.className = "fmt-btn";
  b.textContent = label;
  b.title = title;
  b.onclick = onClick;
  return b;
}

function ndFmtBuildToolbar(ta) {
  const bar = document.createElement("div");
  bar.className = "fmt-toolbar";

  bar.appendChild(ndFmtButton("B", "Bold", () => ndFmtWrapSelection(ta, "**", "**")));
  bar.appendChild(ndFmtButton("I", "Italic", () => ndFmtWrapSelection(ta, "*", "*")));
  bar.appendChild(ndFmtButton("U", "Underline", () => ndFmtWrapSelection(ta, "[u]", "[/u]")));
  bar.appendChild(ndFmtButton("S", "Strikethrough", () => ndFmtWrapSelection(ta, "~~", "~~")));
  bar.appendChild(ndFmtButton("⬛", "Highlight", () => ndFmtWrapSelection(ta, "[mark]", "[/mark]")));
  bar.appendChild(ndFmtButton("📖", "Read-aloud box - boxed text you read to the players", () => ndFmtWrapSelection(ta, "[read]", "[/read]")));
  bar.appendChild(ndFmtButton("🙈", "Spoiler — hidden until clicked", () => ndFmtWrapSelection(ta, "[spoiler]", "[/spoiler]")));
  // Opt-in per textarea (data-fmt-gmonly), not shown on every data-fmt field:
  // strip_gm_only() is only actually wired into the entity/note render,
  // download, and RAG paths this tag needs to be safe on. Offering the
  // button on a field nothing strips it from (Rules already has its own
  // real :::gm block mechanism; Facts/PC notes/board nodes have neither)
  // would be a false sense of security, so those textareas don't get it.
  if (ta.hasAttribute("data-fmt-gmonly")) {
    bar.appendChild(ndFmtButton(
      "🔒",
      `GM only — stripped entirely before a player ever sees or asks AI about it. Also: select text and right-click, or press ${NDFMT_GMONLY_SHORTCUT_LABEL}.`,
      () => ndFmtWrapSelection(ta, "[gmonly]", "[/gmonly]"),
    ));
  }

  const imgBtn = ndFmtButton("🖼", "Insert image, audio, or video (or paste/drag one in)", () => ndFmtInsertImage(ta, imgBtn));
  bar.appendChild(imgBtn);

  // Resize has no selection of its own to click — see ndFmtFindImageRefAtCursor's
  // own comment — so the popup is declared before the button that toggles it.
  const resizePopup = document.createElement("div");
  resizePopup.className = "fmt-popup";
  NDFMT_RESIZE_PCTS.forEach((pct) => {
    const sizeBtn = document.createElement("button");
    sizeBtn.type = "button";
    sizeBtn.textContent = pct + "%";
    sizeBtn.onclick = () => {
      ndFmtSetImageSize(ta, pct);
      resizePopup.classList.remove("fmt-popup-open");
    };
    resizePopup.appendChild(sizeBtn);
  });
  const resizeBtn = ndFmtButton("📐", "Resize the image at the cursor", () => {
    resizePopup.classList.toggle("fmt-popup-open");
  });
  bar.appendChild(resizeBtn);
  bar.appendChild(resizePopup);

  const importBtn = ndFmtButton("📄 Import .md", "Import a .md file into this field (or drag and drop one onto the text area)", () => ndFmtImportMdFile(ta, importBtn));
  importBtn.classList.add("fmt-btn-labeled");
  bar.appendChild(importBtn);

  const sep = document.createElement("div");
  sep.className = "fmt-sep";
  bar.appendChild(sep);

  const colorGroup = document.createElement("div");
  colorGroup.className = "fmt-color-group";
  NDFMT_COLORS.forEach((c) => {
    const sw = document.createElement("button");
    sw.type = "button";
    sw.className = "fmt-swatch";
    sw.style.background = c.value;
    sw.title = `Color: ${c.name}`;
    sw.onclick = () => ndFmtWrapSelection(ta, `[color=${c.value}]`, "[/color]");
    colorGroup.appendChild(sw);
  });
  const custom = document.createElement("input");
  custom.type = "color";
  custom.className = "fmt-custom-color";
  custom.title = "Custom color";
  custom.value = "#ffffff";
  custom.onchange = () => ndFmtWrapSelection(ta, `[color=${custom.value}]`, "[/color]");
  colorGroup.appendChild(custom);
  bar.appendChild(colorGroup);

  ta.parentNode.insertBefore(bar, ta);

  const preview = document.createElement("div");
  preview.className = "fmt-preview";
  ta.parentNode.insertBefore(preview, ta.nextSibling);
  ndFmtRefreshPreview(ta, preview);
  let previewDebounce;
  ta.addEventListener("input", () => {
    clearTimeout(previewDebounce);
    previewDebounce = setTimeout(() => ndFmtRefreshPreview(ta, preview), 250);
  });
}

// ── the selection menu ───────────────────────────────────────────────────────────────────────────────────────────────
// ONE floating menu next to the pointer, shared by the editor (a <textarea data-fmt-gmonly>) and - for a GM - the READ view of an
// entity (its body, summary and notes). Select text and right-click for the full menu, or just let go of a mouse selection for a small
// bubble with the two things a GM reaches for first: hide it from players, or make it a click-to-reveal spoiler. In the read view the
// choice is saved at once (POST /api/entity/{id}/markup finds the selection in the markdown it came from - app/markup_locator.py) and the
// page reloads; in the editor it wraps the selection in the textarea as the toolbar does. Right-click inside a part that is already GM only
// or a spoiler offers to undo it.
// Menu preferences, kept in this browser. "menu": "custom" (default: right-click opens this menu; Shift+right-click the browser's own) or "native" (right-click
// is the browser's own; Shift+right-click opens this menu). "bubble": the small bubble that appears when you let go of a mouse selection ("on"/"off").
function _ndFmtPref(key, dflt) {
  try { return localStorage.getItem("ndfmt_" + key) || dflt; } catch (e) { return dflt; }
}
function _ndFmtSetPref(key, value) {
  try { localStorage.setItem("ndfmt_" + key, value); } catch (e) { /* this visit only */ }
}
// does this right-click belong to our menu (true) or to the browser (false)? Shift flips it, so the other menu is always one key away.
function _ndFmtWantCustom(e) {
  // a finger long-press already has the browser's selection tools: ours comes from the "Text actions" chip instead
  if (_ndFmtCoarse()) return false;
  return (_ndFmtPref("menu", "custom") === "custom") !== !!e.shiftKey;
}
function _ndFmtWantBubble() {
  return _ndFmtPref("bubble", "on") === "on";
}
// the main pointer is a finger (a phone or tablet), whatever the window's width
function _ndFmtCoarse() {
  try { return window.matchMedia("(pointer: coarse)").matches; } catch (e) { return false; }
}

// translate the selected words with the AI backend (GM), shown for review: copy it, or put it in place of the selection
async function _ndFmtTranslateDialog(text, ctx, x, y) {
  const langs = window.ndI18n ? window.ndI18n.languageList() : [["en", "English"]];
  _ndFmtListMenu(x, y, "Translate into…", langs.map(([code, label]) => ({ label, run: async () => {
    _ndFmtNotice("Translating…");
    const d = await _ndFmtJson("/api/translate-text", { text: text.slice(0, 4000), language: code });
    if (!d || !d.text) return;
    const wrap = document.createElement("div");
    wrap.className = "fmt-modal-wrap";
    wrap.style.cssText = "position:fixed;inset:0;background:rgba(0,0,0,.6);z-index:100040;display:flex;align-items:center;justify-content:center";
    const card = document.createElement("div");
    card.style.cssText = "background:var(--bg2);border:1px solid var(--border);border-radius:8px;padding:1rem;width:min(620px,94vw);max-height:88vh;overflow:auto";
    const h = document.createElement("div"); h.textContent = "Translation — " + label; h.style.marginBottom = ".5rem";
    const ta = document.createElement("textarea"); ta.value = d.text; ta.rows = Math.min(14, Math.max(4, d.text.split("\n").length + 2)); ta.readOnly = true;
    ta.style.cssText = "width:100%;box-sizing:border-box;background:var(--bg);border:1px solid var(--border);color:var(--text);border-radius:4px;padding:.45rem;font:inherit";
    const row = document.createElement("div"); row.style.cssText = "display:flex;gap:.5rem;margin-top:.5rem;justify-content:flex-end";
    const mk = (t, f) => { const b = document.createElement("button"); b.type = "button"; b.className = "new-chat-btn"; b.textContent = t; b.style.cssText = "margin:0;width:auto;display:inline-block;padding:.4rem .9rem"; b.onclick = f; return b; };
    const closeIt = () => wrap.remove();
    row.append(mk("Copy", () => _ndFmtCopy(d.text)));
    if (ctx.replace) row.append(mk("Replace the selection", () => { closeIt(); ctx.replace(d.text); }));
    row.append(mk("Close", closeIt));
    wrap.addEventListener("mousedown", (e) => { if (e.target === wrap) closeIt(); });
    card.append(h, ta, row); wrap.appendChild(card); document.body.appendChild(wrap);
    if (window.ndI18n) window.ndI18n.pass(wrap);
  } })));
}

let _ndFmtCtxMenu = null;

function _ndFmtCloseCtxMenu() {
  if (_ndFmtCtxMenu) {
    if (_ndFmtCtxMenu._backdrop) _ndFmtCtxMenu._backdrop.remove();
    _ndFmtCtxMenu.remove();
    _ndFmtCtxMenu = null;
  }
}
// a touch screen (or a narrow window) gets the menu as a sheet at the bottom: big targets, nothing under a fingertip or the selection handles
function _ndFmtTouch() {
  try { return window.matchMedia("(pointer: coarse)").matches || window.innerWidth < 700; } catch (e) { return false; }
}
// put a menu on screen: next to the pointer (mouse) or as a bottom sheet with a dimmed backdrop (touch)
function _ndFmtMount(menu, pageX, pageY) {
  if (_ndFmtTouch()) {
    menu.classList.add("fmt-ctx-sheet");
    const back = document.createElement("div");
    back.className = "fmt-ctx-backdrop";
    document.body.appendChild(back);
    menu._backdrop = back;
  } else {
    menu.style.left = pageX + "px";
    menu.style.top = pageY + "px";
  }
}
document.addEventListener("pointerdown", (e) => {
  if (_ndFmtCtxMenu && !_ndFmtCtxMenu.contains(e.target)) _ndFmtCloseCtxMenu();
}, true);
document.addEventListener("keydown", (e) => {
  if (e.key === "Escape") _ndFmtCloseCtxMenu();
});
// scrolling the page closes a floating menu; scrolling inside the menu (a long one on a small screen) does not
window.addEventListener("scroll", (e) => { if (_ndFmtCtxMenu && !(e.target instanceof Node && _ndFmtCtxMenu.contains(e.target)) && !_ndFmtCtxMenu.classList.contains("fmt-ctx-sheet")) _ndFmtCloseCtxMenu(); }, true);
window.addEventListener("resize", () => { if (_ndFmtCtxMenu && !_ndFmtCtxMenu.classList.contains("fmt-ctx-sheet")) _ndFmtCloseCtxMenu(); });

const NDFMT_GMONLY_SHORTCUT_LABEL = /Mac/.test(navigator.platform || "") ? "⌘⇧G" : "Ctrl+Shift+G";

// action id -> [open, close] (the same syntax the server's app/markup_locator.py ACTIONS writes)
const NDFMT_ACTION_TAGS = {
  gmonly: ["[gmonly]", "[/gmonly]"], spoiler: ["[spoiler]", "[/spoiler]"], mark: ["[mark]", "[/mark]"], read: ["[read]", "[/read]"],
  underline: ["[u]", "[/u]"], bold: ["**", "**"], italic: ["*", "*"], strike: ["~~", "~~"],
};
const NDFMT_UNWRAP_LABELS = { gmonly: "🔓 Show to players again", spoiler: "👁 Remove the spoiler", mark: "Remove the highlight", read: "Remove the read-aloud box",
  for: "🔓 Show to every player", reveal: "⏩ Reveal to players now" };

function _ndFmtNotice(msg, bad, action) {
  const n = document.createElement("div");
  n.className = "fmt-notice" + (bad ? " fmt-notice-bad" : "");
  n.setAttribute("role", "status");
  const t = document.createElement("span");
  t.textContent = msg;
  n.appendChild(t);
  if (action) {
    const b = document.createElement("button");
    b.type = "button"; b.className = "fmt-notice-action"; b.textContent = action.label;
    b.onclick = () => { n.remove(); action.run(); };
    n.appendChild(b);
  }
  document.body.appendChild(n);
  setTimeout(() => n.remove(), action ? 12000 : bad ? 7000 : 2500);
}

async function _ndFmtJson(url, payload) {
  try {
    const res = await fetch(url, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(payload) });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      _ndFmtNotice(data.error || (typeof data.detail === "string" ? data.detail : "") ||
        (res.status === 403 ? "Only the GM can do that." : "That did not work (" + res.status + ")."), true);
      return null;
    }
    return data;
  } catch (e) {
    _ndFmtNotice("Could not reach the server.", true);
    return null;
  }
}

function _ndFmtCopy(text) {
  const done = () => _ndFmtNotice("Copied.");
  if (navigator.clipboard && navigator.clipboard.writeText) {
    navigator.clipboard.writeText(text).then(done, () => _ndFmtNotice("Could not copy.", true));
    return;
  }
  const t = document.createElement("textarea");
  t.value = text; t.style.position = "fixed"; t.style.opacity = "0";
  document.body.appendChild(t); t.select();
  try { document.execCommand("copy"); done(); } catch (e) { _ndFmtNotice("Could not copy.", true); }
  t.remove();
}

function _ndFmtWorldParam() {
  const w = new URLSearchParams(location.search).get("w");
  return w ? "&w=" + encodeURIComponent(w) : "";
}


// ── actions beyond formatting ──
const NDFMT_DICE_RE = /^\s*\d{0,3}\s*d\s*\d{1,4}(\s*[+-]\s*\d{1,4})?\s*$/i;

async function _ndFmtRoll(notation, label) {
  const r = await _ndFmtJson("/api/dice/roll", { notation, label: label ? "from " + label : "" });
  if (!r) return;
  const parts = Array.isArray(r.breakdown) ? r.breakdown.map((b) => {
    if (!b || typeof b !== "object") return String(b);
    const t = String(b.term || "").replace(/^\+/, "");
    return Array.isArray(b.rolls) ? t + " [" + b.rolls.join(", ") + "]" : t;
  }).join(" + ") : "";
  _ndFmtNotice("🎲 " + r.notation + " = " + r.total + (parts ? "   (" + parts + ")" : ""));
}

async function _ndFmtShowOnScreen(item) {
  const r = await _ndFmtJson("/api/display/show", item);
  if (r) _ndFmtNotice("Sent to the second screen.");
}

// a small menu of choices at (x, y) - replaces the current one
function _ndFmtListMenu(pageX, pageY, heading, choices) {
  _ndFmtCloseCtxMenu();
  const menu = document.createElement("div");
  menu.className = "fmt-ctx-menu";
  menu.setAttribute("role", "menu");
  _ndFmtMount(menu, pageX, pageY);
  const h = document.createElement("div");
  h.className = "fmt-ctx-heading"; h.textContent = heading;
  menu.appendChild(h);
  if (!choices.length) {
    const none = document.createElement("div");
    none.className = "fmt-ctx-heading"; none.textContent = "(none)";
    menu.appendChild(none);
  }
  choices.forEach((c) => {
    const b = document.createElement("button");
    b.type = "button"; b.setAttribute("role", "menuitem"); b.textContent = c.label;
    b.onclick = () => { _ndFmtCloseCtxMenu(); c.run(); };
    menu.appendChild(b);
  });
  document.body.appendChild(menu);
  _ndFmtCtxMenu = menu;
  if (!menu.classList.contains("fmt-ctx-sheet")) {
    const r = menu.getBoundingClientRect();
    if (r.right > window.innerWidth) menu.style.left = Math.max(0, pageX - (r.right - window.innerWidth) - 8) + "px";
    if (r.bottom > window.innerHeight) menu.style.top = Math.max(0, pageY - (r.bottom - window.innerHeight) - 8) + "px";
  }
  const first = menu.querySelector("button");
  if (first) first.focus({ preventScroll: true });
}


async function _ndFmtForm(url, fields) {
  try {
    const fd = new FormData();
    Object.keys(fields).forEach((k) => fd.append(k, fields[k]));
    const res = await fetch(url, { method: "POST", body: fd });
    if (!res.ok) { _ndFmtNotice(res.status === 403 ? "You cannot do that here." : "That did not work (" + res.status + ").", true); return null; }
    return res;
  } catch (e) { _ndFmtNotice("Could not reach the server.", true); return null; }
}

async function _ndFmtMakeQuest(text, from) {
  const one = text.replace(/\s+/g, " ").trim();
  const title = one.length > 70 ? one.slice(0, 69) + "…" : one;
  const res = await _ndFmtForm("/quests/new", { title, summary: one.slice(0, 1000), body: from ? "From: " + from + "\n\n" + text : text, status: "active", category: "side" });
  if (res) _ndFmtNotice("Quest created.", false, { label: "Open it", run: () => { location.href = res.url; } });
}

async function _ndFmtMakeFact(text, from) {
  const res = await _ndFmtForm("/facts/new", { content: (from ? from + ": " : "") + text.replace(/\s+/g, " ").trim(), next: "/facts" });
  if (res) _ndFmtNotice("Saved as a GM-only fact.");
}


let _ndFmtPlayerCache = null;
async function _ndFmtPlayers() {
  if (_ndFmtPlayerCache) return _ndFmtPlayerCache;
  try {
    const r = await fetch("/api/world-players");
    _ndFmtPlayerCache = r.ok ? await r.json() : [];
  } catch (e) { _ndFmtPlayerCache = []; }
  return _ndFmtPlayerCache;
}

// pick the moment (your local time) a hidden part appears for players; hands back UTC "YYYY-MM-DDTHH:MM"
function _ndFmtRevealDialog(done) {
  const wrap = document.createElement("div");
  wrap.className = "fmt-modal-back";
  wrap.innerHTML = '<div class="fmt-modal" role="dialog" aria-modal="true" aria-label="Reveal later" style="max-width:26rem">' +
    '<h3>⏳ Reveal to players later</h3><p style="margin:.2rem 0 .6rem;font-size:.85rem">Players see nothing until then; it appears by itself when they next load the page.</p>' +
    '<div class="fmt-modal-styles"></div><div class="fmt-modal-custom"><input type="datetime-local" aria-label="Reveal at" style="font-size:16px"></div>' +
    '<div class="fmt-modal-foot"><button type="button" class="fmt-modal-use" disabled>Set it</button><button type="button" class="fmt-modal-cancel">Cancel</button></div></div>';
  const q = (sel) => wrap.querySelector(sel);
  const input = q("input"), go = q(".fmt-modal-use");
  const pad = (n) => String(n).padStart(2, "0");
  const local = (d) => `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
  const close = () => { wrap.remove(); document.removeEventListener("keydown", onKey, true); };
  const onKey = (e) => { if (e.key === "Escape") { e.stopPropagation(); close(); } };
  document.addEventListener("keydown", onKey, true);
  const set = (d) => { input.value = local(d); go.disabled = false; };
  [["In 1 hour", () => new Date(Date.now() + 3600e3)], ["Tomorrow 9:00", () => { const d = new Date(); d.setDate(d.getDate() + 1); d.setHours(9, 0, 0, 0); return d; }],
   ["In a week", () => new Date(Date.now() + 7 * 864e5)]].forEach(([l, f]) => {
    const b = document.createElement("button");
    b.type = "button"; b.textContent = l; b.onclick = () => set(f());
    q(".fmt-modal-styles").appendChild(b);
  });
  input.addEventListener("input", () => { go.disabled = !input.value; });
  go.onclick = () => {
    const d = new Date(input.value);
    if (isNaN(d)) return;
    close();
    done(d.toISOString().slice(0, 16));
  };
  q(".fmt-modal-cancel").onclick = close;
  wrap.addEventListener("mousedown", (e) => { if (e.target === wrap) close(); });
  document.body.appendChild(wrap);
  input.focus();
}

// the GM's labels on [for] / [reveal] parts of the page ("Only: Aria", "Reveals Fri 18:30")
async function _ndFmtLabelAccessParts() {
  const parts = document.querySelectorAll("[data-for], [data-reveal]");
  if (!parts.length) return;
  const players = await _ndFmtPlayers();
  const name = (id) => (players.find((p) => String(p.id) === id) || {}).name || "player #" + id;
  parts.forEach((el) => {
    if (el.dataset.for !== undefined) {
      el.dataset.label = "🔒 ONLY: " + el.dataset.for.split(",").map(name).join(", ");
    } else {
      const d = new Date(el.dataset.reveal + ":00Z");
      const when = isNaN(d) ? "(bad date - stays hidden)" : d.toLocaleString([], { dateStyle: "medium", timeStyle: "short" });
      el.dataset.label = (!isNaN(d) && d <= new Date() ? "👁 REVEALED " : "⏳ REVEALS ") + when;
    }
  });
}

// AI rewrite of the selection: pick a style (or type an instruction), see the result next to the original, accept or try again.
function _ndFmtRewriteDialog(original, ctx) {
  const wrap = document.createElement("div");
  wrap.className = "fmt-modal-back";
  wrap.innerHTML = '<div class="fmt-modal" role="dialog" aria-modal="true" aria-label="Rewrite with AI">' +
    '<h3>✨ Rewrite with AI</h3><div class="fmt-modal-styles"></div>' +
    '<div class="fmt-modal-custom"><input type="text" maxlength="300" placeholder="…or say how: “make it sound like a sailor”" aria-label="Your instruction"><button type="button" class="fmt-modal-go">Go</button></div>' +
    '<div class="fmt-modal-cols"><div><b>Now</b><div class="fmt-modal-text fmt-modal-old"></div></div><div><b>Rewritten</b><div class="fmt-modal-text fmt-modal-new">Pick a style above.</div></div></div>' +
    '<div class="fmt-modal-foot"><button type="button" class="fmt-modal-use" disabled>Use this</button><button type="button" class="fmt-modal-cancel">Cancel</button></div></div>';
  const q = (sel) => wrap.querySelector(sel);
  q(".fmt-modal-old").textContent = original;
  const out = q(".fmt-modal-new"), use = q(".fmt-modal-use"), input = q(".fmt-modal-custom input");
  let result = "", busy = false;
  const close = () => { wrap.remove(); document.removeEventListener("keydown", onKey, true); };
  const onKey = (e) => { if (e.key === "Escape") { e.stopPropagation(); close(); } };
  document.addEventListener("keydown", onKey, true);
  const run = async (payload) => {
    if (busy) return;
    busy = true; use.disabled = true; out.textContent = "Thinking…";
    try {
      const res = await fetch("/api/ai/rewrite", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(Object.assign({ text: original }, payload)) });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) { out.textContent = data.detail || data.error || "The AI could not do that."; }
      else { result = data.text; out.textContent = result; use.disabled = false; use.focus(); }
    } catch (e) { out.textContent = "Could not reach the server."; }
    busy = false;
  };
  [["shorter", "Shorter"], ["longer", "Longer"], ["creepier", "Creepier"], ["simpler", "Simpler"], ["grammar", "Fix grammar"]].forEach(([k, l]) => {
    const b = document.createElement("button");
    b.type = "button"; b.textContent = l; b.onclick = () => run({ style: k });
    q(".fmt-modal-styles").appendChild(b);
  });
  q(".fmt-modal-go").onclick = () => { if (input.value.trim()) run({ instruction: input.value.trim() }); };
  input.addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); q(".fmt-modal-go").click(); } });
  use.onclick = () => { const r = result; close(); if (r) ctx.replace(r); };
  q(".fmt-modal-cancel").onclick = close;
  wrap.addEventListener("mousedown", (e) => { if (e.target === wrap) close(); });
  document.body.appendChild(wrap);
  input.focus();
}

// ctx: { selected, apply(action) -> runs it, undo: [{tag, run}] , label }
//   compact: only the two hide actions (+ "More" to open the full menu where it is)
function ndFmtOpenMenu(pageX, pageY, ctx, compact) {
  _ndFmtCloseCtxMenu();
  const menu = document.createElement("div");
  menu.className = "fmt-ctx-menu" + (compact ? " fmt-ctx-compact" : "");
  menu.setAttribute("role", "menu");
  // on a touch screen the small "bubble" is skipped: the whole menu opens as a sheet
  if (compact && _ndFmtTouch()) compact = false;
  menu.className = "fmt-ctx-menu" + (compact ? " fmt-ctx-compact" : "");
  _ndFmtMount(menu, pageX, pageY);
  const close = () => _ndFmtCloseCtxMenu();
  const item = (label, title, run) => {
    const b = document.createElement("button");
    b.type = "button"; b.setAttribute("role", "menuitem");
    b.textContent = label;
    if (title) b.title = title;
    b.onclick = () => { close(); run(); };
    return b;
  };
  const sep = () => { const h = document.createElement("hr"); menu.appendChild(h); };
  const heading = (t) => { const h = document.createElement("div"); h.className = "fmt-ctx-h"; h.textContent = t; menu.appendChild(h); };
  const sel = (ctx.selected || "").trim();
  const editor = ctx.kind === "editor";
  const short = sel.length > 28 ? sel.slice(0, 27) + "…" : sel;
  if (sel && !compact) {
    const words = (sel.match(/\S+/g) || []).length;
    const info = document.createElement("div");
    info.className = "fmt-ctx-info";
    info.textContent = words + (words === 1 ? " word" : " words") + " · " + sel.length + " characters";
    menu.appendChild(info);
  }
  (ctx.undo || []).forEach((u) => menu.appendChild(item(NDFMT_UNWRAP_LABELS[u.tag] || "Undo", "", u.run)));
  (ctx.blockItems || []).forEach((b) => menu.appendChild(item(b.label, b.title, b.run)));
  if (sel) {
    if (!compact) heading("Players");
    menu.appendChild(item(`🔒 Hide from players - GM only (${NDFMT_GMONLY_SHORTCUT_LABEL})`,
      "Players never see it - stripped before they get the page or ask the AI about it", () => ctx.apply("gmonly")));
    menu.appendChild(item("🙈 Spoiler - hidden until clicked", "Players see it blurred until they click it", () => ctx.apply("spoiler")));
    if (!compact) menu.appendChild(item("📖 Read-aloud box", "Boxed text for you to read to the table - everyone sees it", () => ctx.apply("read")));
    if (!compact) {
      menu.appendChild(item("👤 Secret for one player…", "Only that player (and you) can see it; other players get nothing",
        async () => {
          const players = await _ndFmtPlayers();
          _ndFmtListMenu(pageX, pageY, "Visible only to…", players.map((p) => ({ label: p.name, run: () => ctx.apply("for:" + p.id) })));
        }));
      menu.appendChild(item("⏳ Reveal to players later…", "Hidden from players until the date you pick, then it appears by itself",
        () => _ndFmtRevealDialog((iso) => ctx.apply("reveal:" + iso))));
    }
  }
  if (compact) {
    if (sel) menu.appendChild(item("⋯ More", "", () => ndFmtOpenMenu(pageX, pageY, ctx, false)));
  } else if (sel) {
    sep();
    heading("Format");
    const row = document.createElement("div");
    row.className = "fmt-ctx-row";
    [["B", "Bold", "bold"], ["I", "Italic", "italic"], ["U", "Underline", "underline"], ["S", "Strikethrough", "strike"], ["⬛", "Highlight", "mark"]]
      .forEach(([t, title, action]) => {
        const b = item(t, title, () => ctx.apply(action));
        b.className = "fmt-ctx-ico";
        b.setAttribute("aria-label", title);
        row.appendChild(b);
      });
    menu.appendChild(row);
    const sw = document.createElement("div");
    sw.className = "fmt-ctx-row";
    NDFMT_COLORS.forEach((c) => {
      const b = document.createElement("button");
      b.type = "button"; b.className = "fmt-swatch"; b.style.background = c.value;
      b.title = "Colour: " + c.name; b.setAttribute("aria-label", b.title);
      b.onclick = () => { close(); ctx.apply("color:" + c.value); };
      sw.appendChild(b);
    });
    menu.appendChild(sw);
    if (ctx.lineFormat) {
      const fr = document.createElement("div");
      fr.className = "fmt-ctx-row";
      [["H", "Heading (toggle ## on each line)", () => ctx.lineFormat("## ")], ["❝", "Quote (toggle > on each line)", () => ctx.lineFormat("> ")],
       ["•", "Bullet list (toggle - on each line)", () => ctx.lineFormat("- ")], ["🔗", "Make it a link", () => ctx.link()], ["⌫", "Clear formatting", () => ctx.clear()]]
        .forEach(([t, title, run]) => {
          const b = item(t, title, run);
          b.className = "fmt-ctx-ico"; b.setAttribute("aria-label", title);
          fr.appendChild(b);
        });
      menu.appendChild(fr);
    }
    if (ctx.replace) {
      menu.appendChild(item("🔤 Change case…", "UPPERCASE, lowercase or Title Case", () => _ndFmtListMenu(pageX, pageY, "Change case", [
        { label: "UPPERCASE", run: () => ctx.replace(sel.toUpperCase()) },
        { label: "lowercase", run: () => ctx.replace(sel.toLowerCase()) },
        { label: "Title Case", run: () => ctx.replace(sel.toLowerCase().replace(/(^|[\s\-"(\[])(\p{L})/gu, (m, a, b) => a + b.toUpperCase())) },
      ])));
      menu.appendChild(item("[[ ]] Link to a page", "Wraps it in [[double brackets]]: it becomes a link to the page of that name", () => ctx.replace("[[" + sel + "]]")));
    }
    sep();
    heading("Do something with it");
    const diceMatch = sel.match(NDFMT_DICE_RE);
    const doing = [];
    if (diceMatch) doing.push(["🎲 Roll " + sel.replace(/\s+/g, ""), "Rolls it and logs it with the table's dice", () => _ndFmtRoll(sel.replace(/\s+/g, ""), ctx.entityName)]);
    doing.push(["📺 Show on the second screen", "Puts this text on the players' display window", () => _ndFmtShowOnScreen({ kind: "text", text: sel.slice(0, 4000), title: ctx.entityName || "" })]);
    doing.push(["🎯 Make a quest from this", "Creates a quest with this text as its summary and opens it", () => _ndFmtMakeQuest(sel, ctx.entityName)]);
    doing.push(["📌 Save as a fact (GM only)", "Adds it to the Facts list, hidden from players", () => _ndFmtMakeFact(sel, ctx.entityName)]);
    if (ctx.replace) doing.push(["✨ Rewrite with AI…", "Shorter, longer, creepier… you see the result before anything changes", () => _ndFmtRewriteDialog(sel, ctx)]);
    doing.push(["🌐 Translate…", "Into another language with the AI; you see it before anything changes", () => _ndFmtTranslateDialog(sel, ctx, pageX, pageY)]);
    doing.push(["🧭 Ask the Workbench about this", "Opens the World Workbench with this as the agent's goal", () => window.open("/workbench?ask=" + encodeURIComponent(sel.slice(0, 1500)) + _ndFmtWorldParam() + "#agent", "_blank")]);
    doing.push(["💬 Ask the AI chat about this", "Opens the AI chat with this in the message box", () => window.open("/ai?ask=" + encodeURIComponent(sel.slice(0, 1500)) + _ndFmtWorldParam(), "_blank")]);
    (ctx.extras || []).forEach((x) => doing.push([x.label, x.title, x.run(pageX, pageY)]));
    doing.forEach(([l, t, run]) => menu.appendChild(item(l, t, run)));
    sep();
    heading("Edit");
    if (editor) {
      menu.appendChild(item("✂ Cut", "", () => ctx.cut()));
      menu.appendChild(item("📋 Copy", "", () => _ndFmtCopy(ctx.selected)));
      menu.appendChild(item("📥 Paste", "", () => ctx.paste()));
      menu.appendChild(item("▦ Select all", "", () => ctx.selectAll()));
    } else {
      menu.appendChild(item("📋 Copy", "", () => _ndFmtCopy(sel)));
    }
    menu.appendChild(item(`🔍 Search the world for “${short}”`, "Opens the search in a new tab",
      () => window.open("/search?q=" + encodeURIComponent(sel.slice(0, 120)) + _ndFmtWorldParam(), "_blank")));
    menu.appendChild(item(`➕ New entity named “${short}”`, "Opens the new-entity form in a new tab",
      () => window.open("/new?kind=note&name=" + encodeURIComponent(sel.slice(0, 120)) + _ndFmtWorldParam(), "_blank")));
  }
  if (!compact && menu.children.length) {
    sep();
    menu.appendChild(item("⚙ Menu options…", "Use the browser's own menu on right-click, hide the selection bubble", () => {
      const native = _ndFmtPref("menu", "custom") === "native";
      const bubble = _ndFmtWantBubble();
      _ndFmtListMenu(pageX, pageY, "Menu options", [
        { label: native ? "✓ Right-click opens the browser's menu (Shift+right-click: this menu)" : "Right-click opens the browser's menu instead (Shift+right-click: this menu)",
          run: () => { _ndFmtSetPref("menu", native ? "custom" : "native"); _ndFmtNotice(native ? "Right-click opens this menu. Shift+right-click opens the browser's." : "Right-click opens the browser's menu. Shift+right-click opens this one."); } },
        { label: bubble ? "✓ Show the small bubble when I select text" : "Show the small bubble when I select text",
          run: () => { _ndFmtSetPref("bubble", bubble ? "off" : "on"); _ndFmtNotice(bubble ? "Selection bubble off. Right-click still opens the menu." : "Selection bubble on."); } },
      ]);
    }));
    const tip = document.createElement("div");
    tip.className = "fmt-ctx-info";
    tip.textContent = _ndFmtPref("menu", "custom") === "native" ? "Shift+right-click: this menu" : "Shift+right-click: the browser's menu";
    menu.appendChild(tip);
  }
  if (!menu.children.length) return;
  document.body.appendChild(menu);
  _ndFmtCtxMenu = menu;
  // Nudge back on-screen near the right/bottom edge (and scroll inside the menu when the window is too short for it). A sheet is pinned to the bottom.
  if (!menu.classList.contains("fmt-ctx-sheet")) {
    menu.style.maxHeight = Math.max(160, window.innerHeight - 16) + "px";
    const rect = menu.getBoundingClientRect();
    const overflowX = rect.right - window.innerWidth;
    const overflowY = rect.bottom - window.innerHeight;
    if (overflowX > 0) menu.style.left = Math.max(0, pageX - overflowX - 8) + "px";
    if (overflowY > 0) menu.style.top = Math.max(window.scrollY + 4, pageY - overflowY - 8) + "px";
  }
  // keyboard: arrows / Home / End move, Enter or Space picks (a button does that itself), Escape closes (document handler)
  menu.addEventListener("keydown", (e) => {
    const btns = Array.from(menu.querySelectorAll("button"));
    const i = btns.indexOf(document.activeElement);
    let to = null;
    if (e.key === "ArrowDown") to = btns[(i + 1) % btns.length];
    else if (e.key === "ArrowUp") to = btns[(i - 1 + btns.length) % btns.length];
    else if (e.key === "Home") to = btns[0];
    else if (e.key === "End") to = btns[btns.length - 1];
    if (to) { e.preventDefault(); to.focus(); }
  });
  const first = menu.querySelector("button");
  if (first && !compact && !menu.classList.contains("fmt-ctx-sheet")) first.focus({ preventScroll: true });
}

// ── touch: a chip that appears while text is selected ──
// There is no right-click on a phone: select words (long-press) and a "Text actions" chip appears at the bottom; tapping it opens the menu as a sheet.
// The browser's own selection toolbar (copy / paste ...) is left alone.
let _ndFmtChip = null;
function _ndFmtHideChip() {
  if (_ndFmtChip) { _ndFmtChip.remove(); _ndFmtChip = null; }
}
function _ndFmtPlaceChip() {
  if (!_ndFmtChip) return;
  // above the on-screen keyboard when there is one
  const vv = window.visualViewport;
  const lift = vv ? Math.max(0, window.innerHeight - vv.height - vv.offsetTop) : 0;
  _ndFmtChip.style.bottom = "calc(" + (14 + lift) + "px + env(safe-area-inset-bottom))";
}
function _ndFmtShowChip(ctx) {
  if (_ndFmtChip) { _ndFmtChip._ctx = ctx; return; }
  const b = document.createElement("button");
  b.type = "button"; b.className = "fmt-chip"; b.textContent = "✨ Text actions";
  b._ctx = ctx;
  // pressing the chip must not take the selection away from the text
  b.addEventListener("pointerdown", (e) => e.preventDefault());
  b.addEventListener("mousedown", (e) => e.preventDefault());
  b.onclick = () => { const c = b._ctx; _ndFmtHideChip(); ndFmtOpenMenu(0, 0, c, false); };
  document.body.appendChild(b);
  _ndFmtChip = b;
  _ndFmtPlaceChip();
  if (window.ndI18n) window.ndI18n.pass(b);
}
function ndFmtSetupTouch() {
  if (window._ndFmtTouchReady) return;
  window._ndFmtTouchReady = true;
  let timer = null;
  const check = () => {
    if (!_ndFmtCoarse() || !_ndFmtWantBubble() || _ndFmtCtxMenu) { _ndFmtHideChip(); return; }
    const a = document.activeElement;
    if (a && a.tagName === "TEXTAREA" && a.hasAttribute("data-fmt-gmonly") && a.selectionEnd - a.selectionStart >= 2) {
      _ndFmtShowChip(_ndFmtEditorContext(a));
      return;
    }
    if (document.querySelector("[data-markup-entity]")) {
      const sel = _ndFmtReadSelection();
      if (sel && sel.text.trim().length >= 2) { _ndFmtShowChip(_ndFmtReadContext(sel, null)); return; }
    }
    _ndFmtHideChip();
  };
  const later = () => { clearTimeout(timer); timer = setTimeout(check, 300); };
  document.addEventListener("selectionchange", later);
  document.addEventListener("touchend", later, { passive: true });
  document.addEventListener("keyup", later);
  if (window.visualViewport) {
    window.visualViewport.addEventListener("resize", _ndFmtPlaceChip);
    window.visualViewport.addEventListener("scroll", _ndFmtPlaceChip);
  }
}

// ── in the editor ──
function _ndFmtEditorContext(ta) {
  const start = ta.selectionStart, end = ta.selectionEnd;
  const ctx = {
    selected: ta.value.slice(start, end),
    kind: "editor",
    lineFormat(prefix) {
      const v = ta.value;
      const from = v.lastIndexOf("\n", start - 1) + 1;
      let to = v.indexOf("\n", end); if (to < 0) to = v.length;
      const lines = v.slice(from, to).split("\n");
      const all = lines.every((l) => !l.trim() || l.startsWith(prefix));
      const out = lines.map((l) => (!l.trim() ? l : all ? l.slice(prefix.length) : prefix + l)).join("\n");
      ta.focus(); ta.setRangeText(out, from, to, "select");
      ta.dispatchEvent(new Event("input", { bubbles: true }));
    },
    link() {
      const url = window.prompt("Link address (https://… or /entity/12):", "https://");
      if (!url || url === "https://") return;
      ta.focus(); ta.setRangeText("[" + ta.value.slice(start, end) + "](" + url.trim() + ")", start, end, "end");
      ta.dispatchEvent(new Event("input", { bubbles: true }));
    },
    clear() {
      const cleaned = ta.value.slice(start, end)
        .replace(/\[\/?(?:u|spoiler|gmonly|mark|color|read)(?:=[^\]\n]{0,20})?\]/gi, "")
        .replace(/(\*\*|__|~~|`)/g, "").replace(/(^|\s)[*_](?=\S)|(?<=\S)[*_](?=\s|$)/g, "$1")
        .replace(/^(\s*)(?:#{1,6}|>|[-*+])\s+/gm, "$1");
      ta.focus(); ta.setRangeText(cleaned, start, end, "select");
      ta.dispatchEvent(new Event("input", { bubbles: true }));
    },
    replace(text) {
      ta.focus();
      ta.setRangeText(text, start, end, "select");
      ta.dispatchEvent(new Event("input", { bubbles: true }));
    },
    apply(action) {
      if (action.startsWith("color:")) return ndFmtWrapSelection(ta, `[color=${action.slice(6)}]`, "[/color]");
      if (action.startsWith("for:")) return ndFmtWrapSelection(ta, `[for=${action.slice(4)}]`, "[/for]");
      if (action.startsWith("reveal:")) return ndFmtWrapSelection(ta, `[reveal=${action.slice(7)}]`, "[/reveal]");
      const t = NDFMT_ACTION_TAGS[action];
      if (t) ndFmtWrapSelection(ta, t[0], t[1]);
    },
    cut() {
      const text = ta.value.slice(start, end);
      _ndFmtCopy(text);
      ta.focus(); ta.setRangeText("", start, end, "end");
      ta.dispatchEvent(new Event("input", { bubbles: true }));
    },
    async paste() {
      // the clipboard can only be read when the browser allows it (a secure page, and you say yes): otherwise Ctrl+V does it
      let text = "";
      try { text = await navigator.clipboard.readText(); } catch (e) { _ndFmtNotice("The browser did not let the page read the clipboard: press Ctrl+V instead.", true); return; }
      ta.focus(); ta.setRangeText(text, start, end, "end");
      ta.dispatchEvent(new Event("input", { bubbles: true }));
    },
    selectAll() { ta.focus(); ta.select(); },
    undo: [],
  };
  // inside a [gmonly] / [spoiler] block already? offer to take it off
  ["gmonly", "spoiler", "read", "for", "reveal"].forEach((tag) => {
    const open = tag === "for" || tag === "reveal" ? `\\[${tag}=[^\\]\\n]*\\]` : `\\[${tag}\\]`;
    const re = new RegExp(`${open}([\\s\\S]*?)\\[/${tag}\\]`, "gi");
    let m;
    while ((m = re.exec(ta.value))) {
      if (m.index <= start && end <= m.index + m[0].length) {
        const at = m.index, inner = m[1], len = m[0].length;
        ctx.undo.push({ tag, run() {
          ta.value = ta.value.slice(0, at) + inner + ta.value.slice(at + len);
          ta.focus();
          ta.selectionStart = at; ta.selectionEnd = at + inner.length;
          ta.dispatchEvent(new Event("input", { bubbles: true }));
        } });
        break;
      }
    }
  });
  return ctx;
}

function ndFmtSetupGmOnlyShortcuts(ta) {
  // Right-click on a selection: the full menu. Nothing selected: the browser's own menu (paste, spellcheck) is left alone - unless the
  // caret is inside a GM-only part or a spoiler, where the menu offers to undo it.
  ta.addEventListener("contextmenu", (e) => {
    if (!_ndFmtWantCustom(e)) return; // the browser's own menu (Shift+right-click, or your choice in Menu options)
    const ctx = _ndFmtEditorContext(ta);
    if (ta.selectionStart === ta.selectionEnd && !ctx.undo.length) return;
    e.preventDefault();
    ndFmtOpenMenu(e.pageX, e.pageY, ctx, false);
  });
  // Select with the mouse and let go: a small bubble at the pointer offers to hide it from players (no right-click needed).
  ta.addEventListener("mouseup", (e) => {
    if (e.button !== 0 || !_ndFmtWantBubble() || _ndFmtCoarse()) return;
    setTimeout(() => {
      if (ta.selectionEnd - ta.selectionStart < 2) return;
      ndFmtOpenMenu(e.pageX + 6, e.pageY + 12, _ndFmtEditorContext(ta), true);
    }, 0);
  });
  ta.addEventListener("keydown", (e) => {
    if (!(e.ctrlKey || e.metaKey) || !e.shiftKey || e.key.toLowerCase() !== "g") return;
    if (ta.selectionStart === ta.selectionEnd) return;
    e.preventDefault();
    ndFmtWrapSelection(ta, "[gmonly]", "[/gmonly]");
  });
}

// ── in the read view (a GM, on an entity page: elements carry data-markup-field="body|summary|note") ──
function _ndFmtReadField(node) {
  const el = node && (node.nodeType === 1 ? node : node.parentElement);
  return el && el.closest ? el.closest("[data-markup-field]") : null;
}

function _ndFmtBlockOf(node) {
  const el = node.nodeType === 1 ? node : node.parentElement;
  return (el && el.closest("p, li, h1, h2, h3, h4, h5, h6, td, th, blockquote, .gm-only-text, section, div")) || document.body;
}

// what the page selection is, where it lives, and a little text around it (to tell a repeated phrase apart)
function _ndFmtReadSelection() {
  const s = window.getSelection();
  if (!s || s.isCollapsed || !s.rangeCount) return null;
  const range = s.getRangeAt(0);
  const field = _ndFmtReadField(range.commonAncestorContainer);
  if (!field || !field.closest("[data-markup-entity]")) return null;
  const text = s.toString();
  if (!text.trim()) return null;
  const b = document.createRange();
  b.selectNodeContents(_ndFmtBlockOf(range.startContainer));
  b.setEnd(range.startContainer, range.startOffset);
  const a = document.createRange();
  a.selectNodeContents(_ndFmtBlockOf(range.endContainer));
  a.setStart(range.endContainer, range.endOffset);
  return { field, text, before: b.toString().slice(-80), after: a.toString().slice(0, 80) };
}

const NDFMT_UNDO_KEY = "ndfmt-undo";
const NDFMT_DONE_LABELS = {
  gmonly: "Hidden from players.", spoiler: "Made a spoiler.", mark: "Highlighted.", read: "Made a read-aloud box.", "unwrap:for": "Shown to every player.", "unwrap:reveal": "Revealed now.", underline: "Underlined.", bold: "Made bold.",
  italic: "Made italic.", strike: "Struck through.", replace: "Text replaced.",
  "unwrap:gmonly": "Shown to players again.", "unwrap:spoiler": "Spoiler removed.", "unwrap:mark": "Highlight removed.", "unwrap:read": "Read-aloud box removed.",
};

function _ndFmtReadBase(field) {
  return { field: field.dataset.markupField, note_id: field.dataset.noteId ? +field.dataset.noteId : null };
}

async function _ndFmtReadPost(field, payload) {
  const entityId = field.closest("[data-markup-entity]").dataset.markupEntity;
  const data = await _ndFmtJson(`/api/entity/${entityId}/markup`, Object.assign(_ndFmtReadBase(field), payload));
  if (!data) return;
  // keep what is needed to undo it across the reload: the page offers "Undo" for a minute
  try {
    if (data.undo) sessionStorage.setItem(NDFMT_UNDO_KEY, JSON.stringify({
      entityId, base: _ndFmtReadBase(field), undo: data.undo, at: Date.now(),
      label: NDFMT_DONE_LABELS[payload.action] || (payload.action.startsWith("color:") ? "Coloured." : payload.action.startsWith("for:") ? "Now a secret for that player." : payload.action.startsWith("reveal:") ? "Will be revealed to players on that date." : "Done."),
    }));
    else sessionStorage.removeItem(NDFMT_UNDO_KEY);
  } catch (e) { /* storage blocked: the change is saved, there is just no Undo button */ }
  location.reload();
}

function _ndFmtShowPendingUndo() {
  let saved = null;
  try {
    saved = JSON.parse(sessionStorage.getItem(NDFMT_UNDO_KEY) || "null");
    sessionStorage.removeItem(NDFMT_UNDO_KEY);
  } catch (e) { return; }
  const art = document.querySelector("[data-markup-entity]");
  if (!saved || !art || String(saved.entityId) !== art.dataset.markupEntity || Date.now() - saved.at > 60000) return;
  _ndFmtNotice(saved.label, false, { label: "Undo", run: async () => {
    const d = await _ndFmtJson(`/api/entity/${saved.entityId}/markup`,
      Object.assign({}, saved.base, { action: "restore", previous: saved.undo.previous, expected: saved.undo.expected }));
    if (d) location.reload();
  } });
}

function _ndFmtReadContext(sel, target) {
  const ctx = { selected: sel ? sel.text : "", undo: [], kind: "read" };
  const field = sel ? sel.field : _ndFmtReadField(target);
  const art = field && field.closest("[data-markup-entity]");
  const h1 = art && art.querySelector("h1");
  ctx.entityName = h1 ? h1.textContent.trim().slice(0, 120) : "";
  ctx.apply = (action) => _ndFmtReadPost(sel.field, { action, text: sel.text, before: sel.before, after: sel.after });
  if (sel) {
    ctx.replace = (text) => _ndFmtReadPost(sel.field, { action: "replace", text: sel.text, before: sel.before, after: sel.after, replacement: text });
    ctx.extras = [{
      label: "✉ Send to a player…", title: "Sends this text to one player as a private note (GM-only parts are never sent)",
      run: (x, y) => async () => {
        let players = [];
        try { const r = await fetch("/api/world-players"); players = r.ok ? await r.json() : []; } catch (e) { /* none */ }
        _ndFmtListMenu(x, y, "Send to…", players.map((p) => ({ label: p.name, run: async () => {
          const d = await _ndFmtJson(`/api/entity/${art.dataset.markupEntity}/send-to-player`,
            Object.assign(_ndFmtReadBase(sel.field), { user_id: p.id, text: sel.text, before: sel.before, after: sel.after }));
          if (d) _ndFmtNotice("Sent to " + d.player + " as a private note.");
        } })));
      },
    }];
    const one = sel.text.trim().replace(/\s+/g, " ");
    if (one.length >= 2 && one.length <= 64 && art) {
      ctx.extras.push({
        label: "🏷 Add “" + (one.length > 22 ? one.slice(0, 21) + "…" : one) + "” as another name for this entity",
        title: "Search and auto-links will know the entity by this name too",
        run: () => async () => {
          const d = await _ndFmtJson(`/api/entity/${art.dataset.markupEntity}/alias`, { alias: one });
          if (d) _ndFmtNotice("Added. Other names: " + d.aliases);
        },
      });
    }
  }
  if (field && target && target.closest) {
    [["gmonly", ".gm-only-text"], ["spoiler", ".spoiler-text"], ["read", ".read-aloud"], ["for", ".for-only-text"], ["reveal", ".reveal-later-text"]].forEach(([tag, css]) => {
      const box = target.closest(css);
      if (!box || !field.contains(box)) return;
      const index = Array.prototype.indexOf.call(field.querySelectorAll(css), box);
      ctx.undo.push({ tag, run: () => _ndFmtReadPost(field, { action: "unwrap:" + tag, index, snippet: box.textContent.trim().slice(0, 60) }) });
    });
  }
  return ctx;
}

// ── right-click with nothing selected: the block under the pointer ──
function _ndFmtOwnText(el) {
  const c = el.cloneNode(true);
  c.querySelectorAll("ul, ol").forEach((n) => n.remove());
  return c.textContent.replace(/\s+/g, " ").trim();
}

function _ndFmtBlockSelections(target, field) {
  const el = target.closest && target.closest("p, li, h1, h2, h3, h4, h5, h6, blockquote");
  if (!el || !field.contains(el) || el.closest("table, .gm-only-text, .spoiler-text")) return null;
  const tail = (n) => (n ? n.textContent.replace(/\s+/g, " ").trim().slice(-80) : "");
  const head = (n) => (n ? n.textContent.replace(/\s+/g, " ").trim().slice(0, 80) : "");
  const mk = (text, prev, next) => ({ field, text, before: tail(prev), after: head(next) });
  const level = /^H([1-6])$/.exec(el.tagName);
  if (!level) {
    const text = _ndFmtOwnText(el);
    if (text.length < 2) return null;
    const noun = el.tagName === "LI" ? "list item" : el.tagName === "BLOCKQUOTE" ? "quote" : "paragraph";
    return { noun, whole: mk(text, el.previousElementSibling, el.nextElementSibling) };
  }
  const n = +level[1], parts = [el];
  for (let s = el.nextElementSibling; s; s = s.nextElementSibling) {
    const m = /^H([1-6])$/.exec(s.tagName);
    if (m && +m[1] <= n) break;
    parts.push(s);
  }
  const last = parts[parts.length - 1];
  const out = { noun: "heading", only: mk(_ndFmtOwnText(el), el.previousElementSibling, el.nextElementSibling) };
  if (parts.length > 1) out.section = mk(parts.map((x) => x.textContent.replace(/\s+/g, " ").trim()).join("\n\n"), el.previousElementSibling, last.nextElementSibling);
  return out;
}

function _ndFmtBlockItems(target, field) {
  const b = _ndFmtBlockSelections(target, field);
  if (!b) return [];
  const go = (sel, action) => () => _ndFmtReadPost(field, { action, text: sel.text, before: sel.before, after: sel.after });
  const items = [];
  if (b.section) items.push({ label: "🔒 Hide this whole section from players", title: "The heading and everything under it", run: go(b.section, "gmonly") });
  const one = b.whole || b.only;
  items.push({ label: `🔒 Hide this ${b.noun} from players`, title: "Players never see it", run: go(one, "gmonly") });
  items.push({ label: `🙈 Make this ${b.noun} a spoiler`, title: "Players see it blurred until they click it", run: go(one, "spoiler") });
  return items;
}

function _ndFmtEntityLinkId(a) {
  try {
    const u = new URL(a.getAttribute("href"), location.href);
    const m = u.origin === location.origin && /^\/entity\/(\d+)\/?$/.exec(u.pathname);
    return m ? { id: +m[1], url: u.pathname } : null;
  } catch (e) { return null; }
}

function _ndFmtLinkItems(a) {
  const t = _ndFmtEntityLinkId(a);
  if (!t) return [];
  const name = a.textContent.trim().slice(0, 60);
  const items = [
    { label: "↗ Open in a new tab", title: "", run: () => window.open(t.url, "_blank") },
  ];
  if (window.ndFloat) items.push({ label: "🪟 Open in a floating window", title: "A small window you can park on another monitor", run: () => window.ndFloat(t.url, { title: name }) });
  items.push({ label: "📺 Show on the second screen", title: "Sends this entity to the players' display window", run: () => _ndFmtShowOnScreen({ kind: "entity", entity_id: t.id }) });
  if (window.ndCampaignPin) items.push({ label: "🗝 Add to Campaign Room", title: "Pin it in your campaign (Alt+P pins the page you are on)", run: () => window.ndCampaignPin.pin({ kind: "entity", ref: String(t.id) }, name) });
  items.push({ label: "📋 Copy link", title: "", run: () => _ndFmtCopy(location.origin + t.url) });
  if (window.ndRenameEntity) items.push({ label: "✏ Rename…", title: "Change this entity's name", run: () => window.ndRenameEntity(t.id, name) });
  return items;
}

// Stretch a picture on the read view: hover shows a grip at its corner, dragging it resizes the picture live and, on release, writes
// the new size into the text ("size:NN" in the picture's title, see the header) through the markup route. 100% removes the marker.
// The server counts pictures in the source in reading order and refuses when the n-th one is not this address, so a wrong guess
// changes nothing.
function _ndFmtSetupImageStretch() {
  const grip = document.createElement("div");
  grip.className = "nd-img-grip";
  grip.title = "Drag to resize this picture";
  grip.setAttribute("aria-hidden", "true");
  grip.textContent = "⇲";
  grip.style.cssText = "position:absolute;display:none;z-index:50;width:22px;height:22px;line-height:22px;text-align:center;" +
    "background:var(--neon,#0ff);color:#000;border-radius:4px;cursor:nwse-resize;font-size:15px;touch-action:none;user-select:none;opacity:.9";
  document.body.appendChild(grip);
  let img = null, drag = null, hideTimer = null;
  const place = () => {
    if (!img || !img.isConnected) { grip.style.display = "none"; return; }
    const r = img.getBoundingClientRect();
    grip.style.left = (r.right + window.scrollX - 24) + "px";
    grip.style.top = (r.bottom + window.scrollY - 24) + "px";
    grip.style.display = "block";
  };
  const fieldOf = (el) => el.closest && el.closest("[data-markup-field]");
  document.addEventListener("pointerover", (e) => {
    const t = e.target;
    if (drag || !t || t.tagName !== "IMG" || !fieldOf(t) || !t.closest("[data-markup-entity]")) return;
    clearTimeout(hideTimer);
    img = t;
    place();
  });
  document.addEventListener("pointerout", (e) => {
    if (drag || e.target !== img) return;
    hideTimer = setTimeout(() => { if (!drag && !grip.matches(":hover")) grip.style.display = "none"; }, 400);
  });
  grip.addEventListener("pointerover", () => clearTimeout(hideTimer));
  grip.addEventListener("pointerout", () => { if (!drag) hideTimer = setTimeout(() => { grip.style.display = "none"; }, 400); });
  window.addEventListener("scroll", () => { if (!drag) place(); }, { passive: true });
  grip.addEventListener("pointerdown", (e) => {
    if (!img) return;
    e.preventDefault();
    grip.setPointerCapture(e.pointerId);
    const box = (img.parentElement || document.body).getBoundingClientRect();
    drag = { x: e.clientX, w: img.getBoundingClientRect().width, container: Math.max(box.width, 1), before: img.style.width, pct: null };
  });
  grip.addEventListener("pointermove", (e) => {
    if (!drag) return;
    const raw = (drag.w + (e.clientX - drag.x)) / drag.container * 100;
    drag.pct = Math.max(NDFMT_MIN_SIZE_PCT, Math.min(NDFMT_MAX_SIZE_PCT, Math.round(raw / 5) * 5));
    img.style.width = drag.pct + "%";
    img.style.maxWidth = "none";
    place();
  });
  const finish = async (e) => {
    if (!drag) return;
    const d = drag;
    drag = null;
    try { grip.releasePointerCapture(e.pointerId); } catch (err) { /* already released */ }
    if (d.pct == null) return;
    const field = fieldOf(img);
    const all = Array.from(field.querySelectorAll("img"));
    const src = img.getAttribute("src") || "";
    const entityId = field.closest("[data-markup-entity]").dataset.markupEntity;
    const base = _ndFmtReadBase(field);
    const data = await _ndFmtJson(`/api/entity/${entityId}/markup`,
      Object.assign({}, base, { action: "imgsize:" + d.pct, index: all.indexOf(img), snippet: src }));
    if (!data) { img.style.width = d.before; img.style.maxWidth = ""; place(); return; }
    if (data.undo) _ndFmtNotice(`Picture set to ${d.pct}%.`, false, { label: "Undo", run: async () => {
      const u = await _ndFmtJson(`/api/entity/${entityId}/markup`,
        Object.assign({}, base, { action: "restore", previous: data.undo.previous, expected: data.undo.expected }));
      if (u) location.reload();
    } });
  };
  grip.addEventListener("pointerup", finish);
  grip.addEventListener("pointercancel", finish);
}

function ndFmtSetupReadMode() {
  if (window._ndFmtReadReady || !document.querySelector("[data-markup-entity]")) return;
  window._ndFmtReadReady = true;
  _ndFmtSetupImageStretch();
  _ndFmtShowPendingUndo();
  _ndFmtLabelAccessParts();
  document.addEventListener("contextmenu", (e) => {
    const t = e.target;
    if (!t.closest || t.closest("textarea, input") || !t.closest("[data-markup-entity]")) return;
    if (!_ndFmtWantCustom(e)) return; // the browser's own menu
    const field = t.closest("[data-markup-field]");
    const link = t.closest("a[href]");
    const linkItems = link ? _ndFmtLinkItems(link) : [];
    if (!field && !linkItems.length) return;
    const sel = field ? _ndFmtReadSelection() : null;
    const ctx = field ? _ndFmtReadContext(sel, t) : { selected: "", undo: [] };
    if (!sel) ctx.blockItems = link ? linkItems : (ctx.undo.length ? [] : _ndFmtBlockItems(t, field));
    else if (linkItems.length) ctx.blockItems = linkItems;
    if (!sel && !ctx.undo.length && !(ctx.blockItems || []).length) return;
    e.preventDefault();
    ndFmtOpenMenu(e.pageX, e.pageY, ctx, false);
  });
  document.addEventListener("mouseup", (e) => {
    if (e.button !== 0 || !_ndFmtWantBubble() || _ndFmtCoarse() || !e.target.closest || !e.target.closest("[data-markup-field]")) return;
    setTimeout(() => {
      const sel = _ndFmtReadSelection();
      if (!sel || sel.text.trim().length < 2) return;
      ndFmtOpenMenu(e.pageX + 6, e.pageY + 12, _ndFmtReadContext(sel, null), true);
    }, 0);
  });
  document.addEventListener("keydown", (e) => {
    if (!(e.ctrlKey || e.metaKey) || !e.shiftKey || e.key.toLowerCase() !== "g") return;
    if (e.target.closest && e.target.closest("textarea, input")) return;
    const sel = _ndFmtReadSelection();
    if (!sel) return;
    e.preventDefault();
    _ndFmtReadContext(sel, null).apply("gmonly");
  });
}

function ndFmtInit() {
  ndFmtSetupTouch();
  ndFmtSetupReadMode();
  document.querySelectorAll("textarea[data-fmt]").forEach((ta) => {
    if (ta.dataset.fmtReady) return;
    ta.dataset.fmtReady = "1";
    ndFmtBuildToolbar(ta);
    ndFmtSetupDragDrop(ta);
    ndFmtSetupPaste(ta);
    if (ta.hasAttribute("data-fmt-gmonly")) ndFmtSetupGmOnlyShortcuts(ta);
  });
}

if (document.readyState === "loading") {
  document.addEventListener("DOMContentLoaded", ndFmtInit);
} else {
  ndFmtInit();
}
