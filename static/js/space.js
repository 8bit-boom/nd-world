/* "What takes space" on the Export page (GM). Labels are written as whole text nodes so that the interface translation finds them. */
(function (root) {
  "use strict";
  const API = "/api/space";
  const KINDS = {
    video: "Video", audio: "Audio", recording: "Session recordings", jpeg: "JPEG pictures", png: "PNG pictures", web_image: "AVIF, WebP and GIF pictures",
    preview: "Previews the app can make again", document: "Documents and text", other: "Other files",
  };

  function sizeText(bytes) {
    const n = Number(bytes) || 0;
    if (n >= 1073741824) return (n / 1073741824).toFixed(1) + " GB";
    if (n >= 1048576) return (n / 1048576).toFixed(1) + " MB";
    if (n >= 1024) return Math.round(n / 1024) + " KB";
    return n + " B";
  }
  /* what could be saved: [what it is, size, what this version does about it] */
  function savings(estimate) {
    const out = [];
    if (estimate.preview) out.push(["Previews the app can make again", sizeText(estimate.preview), "Can be left out of automatic backups (on by default)."]);
    if (estimate.jpeg) out.push(["JPEG pictures, packed byte for byte", sizeText(estimate.jpeg), "Not available in this version."]);
    if (estimate.png) out.push(["PNG pictures as lossless WebP", sizeText(estimate.png), "Pictures already here are not converted by this version."]);
    if (estimate.wav_files) out.push(["WAV sound files", sizeText(estimate.wav_files), "Could be stored as FLAC. Not available in this version; no figure is promised."]);
    return out;
  }

  function start() {
    const $ = function (id) { return document.getElementById(id); };
    if (!$("space-card")) return;
    function el(tag, text) {
      const e = document.createElement(tag);
      if (text !== undefined) e.textContent = text;
      return e;
    }
    function data(text) {
      const s = el("span", text);
      s.setAttribute("translate", "no");
      return s;
    }
    /* a translatable label followed by data that is never translated */
    function item(label, value, note) {
      const li = el("li");
      if (label) li.appendChild(el("span", label));
      if (value) li.appendChild(data((label ? ": " : "") + value));
      if (note) { li.appendChild(data(" · ")); li.appendChild(el("span", note)); }
      return li;
    }
    function call(path) {
      return fetch(API + path, { credentials: "same-origin" }).then(function (r) {
        return r.json().catch(function () { return {}; }).then(function (j) {
          if (!r.ok) throw new Error(j.detail || "The request failed");
          return j;
        });
      });
    }
    function show(j) {
      $("space-total").textContent = sizeText(j.bytes);
      const body = $("space-kinds");
      body.textContent = "";
      [{ kind: "database", files: 1, bytes: j.database }].concat(j.kinds.slice().sort(function (a, b) { return b.bytes - a.bytes; })).forEach(function (k) {
        const tr = el("tr");
        const name = el("td");
        name.appendChild(el("span", k.kind === "database" ? "Database" : KINDS[k.kind] || k.kind));
        tr.appendChild(name);
        const files = el("td", String(k.files));
        const size = el("td", sizeText(k.bytes));
        files.setAttribute("translate", "no");
        size.setAttribute("translate", "no");
        tr.appendChild(files);
        tr.appendChild(size);
        body.appendChild(tr);
      });
      const list = $("space-savings");
      list.textContent = "";
      savings(j.estimate).forEach(function (row) { list.appendChild(item(row[0], row[1], row[2])); });
      if (!list.childNodes.length) list.appendChild(item("Nothing worth mentioning."));
      const choices = $("space-choices");
      choices.textContent = "";
      [["Everything", "all"], ["Everything except video and audio", "no_av"], ["Only video, audio and recordings", "av"], ["Database and text only", "data"]].forEach(function (c) {
        choices.appendChild(item(c[0], sizeText(j.choices[c[1]])));
      });
      const largest = $("space-largest");
      largest.textContent = "";
      j.largest.forEach(function (f) { largest.appendChild(item("", f.path + " · " + sizeText(f.bytes))); });
      const outside = $("space-outside");
      outside.textContent = "";
      outside.appendChild(el("span", "Not in automatic backups (copies the server makes itself):"));
      outside.appendChild(data(" pre-upgrade/ " + sizeText(j.not_in_backups.pre_upgrade) + ", map_tiles/ " + sizeText(j.not_in_backups.map_tiles)));
      $("space-result").hidden = false;
    }
    function ask(button, path, then) {
      $(button).disabled = true;
      const message = $("space-message");
      message.textContent = "Looking. This can take a while.";
      call(path).then(function (j) { message.textContent = ""; then(j); })
        .catch(function (e) { message.textContent = e.message; })
        .then(function () { $(button).disabled = false; });
    }
    $("space-scan").addEventListener("click", function () { ask("space-scan", "", show); });
    $("space-dup").addEventListener("click", function () {
      ask("space-dup", "/duplicates", function (j) {
        const box = $("space-dup-result");
        box.textContent = "";
        box.appendChild(el("h3", "Duplicates"));
        box.appendChild(el("p", "Duplicates already take no extra space in automatic backups. Nothing is deleted here."));
        if (!j.count) { box.appendChild(el("p", "No duplicates were found.")); return; }
        const p = el("p");
        p.appendChild(el("span", "Extra space on this server:"));
        p.appendChild(data(" " + sizeText(j.extra_bytes)));
        box.appendChild(p);
        const ul = el("ul");
        j.groups.forEach(function (g) { ul.appendChild(item("", sizeText(g.bytes) + " · " + g.paths.join(" = "))); });
        box.appendChild(ul);
      });
    });
    $("space-unused").addEventListener("click", function () {
      ask("space-unused", "/unused", function (j) {
        const box = $("space-unused-result");
        box.textContent = "";
        box.appendChild(el("h3", "No reference found"));
        box.appendChild(el("p", "This can be wrong; nothing is deleted here."));
        box.appendChild(el("p", "Recordings and session media are not checked."));
        if (!j.count) { box.appendChild(el("p", "Every file is referred to somewhere.")); return; }
        const p = el("p");
        p.appendChild(data(j.count + " · " + sizeText(j.bytes)));
        box.appendChild(p);
        const ul = el("ul");
        j.files.forEach(function (f) { ul.appendChild(item("", f.path + " · " + sizeText(f.bytes))); });
        box.appendChild(ul);
      });
    });
  }

  const api = { sizeText: sizeText, savings: savings, KINDS: KINDS };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  if (typeof document !== "undefined") {
    if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start);
    else start();
  }
})(typeof window !== "undefined" ? window : globalThis);
