const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const template = fs.readFileSync(path.join(__dirname, "../../../assets/templates/ai_chat/_tab_chat.html"), "utf8");
const script = fs.readFileSync(path.join(__dirname, "../../../static/js/ai-chat-core.js"), "utf8");

test("streaming chat has a separate polite milestone live region", () => {
  assert.match(template, /id="ai-chat-live-status"[^>]+role="status"[^>]+aria-live="polite"/);
  assert.match(script, /_announceChat\('Finding relevant world lore\.'\)/);
  assert.match(script, /_announceChat\('The reply has started\.'\)/);
  assert.match(script, /_announceChat\('Reply complete\./);
  assert.doesNotMatch(template, /id="ai-messages"[^>]+aria-live/);
});

test("dynamic chat icon controls provide contextual accessible names", () => {
  assert.match(script, /Move chat “/);
  assert.match(script, /Delete project “/);
  assert.match(script, /Remove model /);
  assert.match(script, /Delete background job “/);
  assert.match(template, /aria-label="Close RAG settings"/);
});
