"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const { hint, html } = require("../../../static/js/studio-hints.js");

test("each known Studio failure gets its next step", () => {
  const cases = [
    ["Studio rejected the saved API key (HTTP 401)", "#llm-api-key"],
    ["Invalid or expired API key", "#llm-api-key"],
    ["Unsloth Studio unreachable: ConnectError: tcp connect error", "#studio-server"],
    ["Failed to fetch", "#studio-server"],
    ["no chat model is loaded in Studio right now", "#cl-card"],
    ["This Studio build doesn't provide audio — update Studio to use it", "#studio-caps-btn"],
    ["CUDA error: out of memory", "#cl-card"],
  ];
  for (const [msg, anchor] of cases) {
    const h = hint(msg);
    assert.ok(h, msg);
    assert.ok(h.href.endsWith(anchor), msg + " -> " + h.href);
    assert.ok(h.text && h.label);
  }
  assert.equal(hint("Invalid or expired API key").label, "Paste a new key");
  assert.equal(hint("Unsloth Studio unreachable: x").label, "Studio settings");
});

test("ordinary sentences have no hint", () => {
  assert.equal(hint("a normal sentence"), null);
  assert.equal(hint(""), null);
  assert.equal(hint(null), null);
});

test("html escapes the message and adds the link", () => {
  const out = html("<b>x</b> 401");
  assert.ok(out.includes("&lt;b&gt;"));
  assert.ok(!out.includes("<b>"));
  assert.ok(out.includes('<a href="/settings?tab=system#llm-api-key">Paste a new key</a>'));
  assert.equal(html("plain <i>text</i>"), "plain &lt;i&gt;text&lt;/i&gt;");
});
