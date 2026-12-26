/* "Archive for cold storage" on the Export page (GM). Labels are written as whole text nodes so that the interface translation finds them. */
(function (root) {
  "use strict";
  const API = "/api/cold-archive";

  function sizeText(bytes) {
    const n = Number(bytes) || 0;
    if (n >= 1073741824) return (n / 1073741824).toFixed(1) + " GB";
    if (n >= 1048576) return (n / 1048576).toFixed(1) + " MB";
    if (n >= 1024) return Math.round(n / 1024) + " KB";
    return n + " B";
  }
  /* the size of the parts the form asks for, in MB; null when it is not a size */
  function partSize(choice, custom) {
    const n = Number(choice === "custom" ? custom : choice);
    return Number.isInteger(n) && n >= (choice === "custom" ? 1 : 0) && n <= 1048576 ? n : null;
  }

  function passwordsMatch(a, b) {
    return a === b;
  }

  function start() {
    const $ = function (id) { return document.getElementById(id); };
    if (!$("cold-card")) return;
    let timer = null;
    function say(label, value) {
      const box = $("cold-message");
      box.textContent = "";
      if (label) {
        const span = document.createElement("span");
        span.textContent = label;
        box.appendChild(span);
      }
      if (value) {
        const data = document.createElement("span");
        data.textContent = " " + value;
        data.setAttribute("translate", "no");
        box.appendChild(data);
      }
    }
    function call(url, body) {
      const init = { credentials: "same-origin" };
      if (body !== undefined) {
        init.method = "POST";
        init.headers = { "Content-Type": "application/json" };
        init.body = JSON.stringify(body);
      }
      return fetch(url, init).then(function (r) {
        return r.json().catch(function () { return {}; }).then(function (j) {
          if (!r.ok) throw new Error(j.detail || "The request failed");
          return j;
        });
      });
    }
    function link(name, size) {
      const li = document.createElement("li");
      const a = document.createElement("a");
      a.href = API + "/part/" + encodeURIComponent(name);
      a.textContent = name;
      a.setAttribute("translate", "no");
      li.appendChild(a);
      if (size !== undefined) {
        const s = document.createElement("span");
        s.textContent = " " + sizeText(size);
        s.setAttribute("translate", "no");
        li.appendChild(s);
      }
      return li;
    }
    function show(j) {
      $("cold-form").hidden = !!j.archive;
      $("cold-archive").hidden = !j.archive;
      $("cold-source").hidden = typeof j.source_bytes !== "number";
      $("cold-source-size").textContent = sizeText(j.source_bytes);
      const running = j.job && j.job.kind === "cold_archive";
      $("cold-make").disabled = !!j.job;
      clearTimeout(timer);
      if (running) {
        say("Working:", j.job.step);
        timer = setTimeout(load, 2000);
      } else if (j.last && !j.last.ok) say("The archive was not made:", j.last.error);
      if (!j.archive) return;
      $("cold-made").textContent = new Date(j.archive.created_at * 1000).toLocaleString();
      const list = $("cold-parts");
      list.textContent = "";
      let total = 0;
      j.archive.parts.forEach(function (p) {
        total += p.size;
        list.appendChild(link(p.name, p.size));
      });
      list.appendChild(link("SHA256SUMS.txt"));
      const skipped = j.archive.skipped || [];
      $("cold-skipped").hidden = !skipped.length;
      $("cold-skipped-list").textContent = skipped.join(", ");
      $("cold-delete-size").textContent = "(" + sizeText(total) + ")";
      if (j.last && j.last.ok && !$("cold-message").textContent) say("The archive was checked against the server's files.");
    }
    function load() {
      return call(API).then(show).catch(function (e) { say("", e.message); });
    }
    $("cold-part").addEventListener("change", function () { $("cold-custom-label").hidden = $("cold-part").value !== "custom"; });
    $("cold-make").addEventListener("click", function () {
      const size = partSize($("cold-part").value, $("cold-custom").value);
      if (size === null) return say("Choose the size of the parts");
      const password = $("cold-password").value;
      const again = $("cold-password-again").value;
      if (!passwordsMatch(password, again)) return say("The two passwords are not the same");
      say("");
      call("/export/cold-archive", { part_mb: size, password: password, password_confirm: again }).then(function () {
        $("cold-password").value = "";
        $("cold-password-again").value = "";
        return load();
      }).catch(function (e) { say("", e.message); });
    });
    $("cold-check").addEventListener("click", function () {
      say("Checking the archive");
      call(API + "/check", {}).then(function (j) {
        if (j.damaged.length) say("Missing or changed:", j.damaged.join(", "));
        else say("Every part is there and unchanged.");
      }).catch(function (e) { say("", e.message); });
    });
    $("cold-delete").addEventListener("click", function () {
      if (!confirm($("cold-delete-hint").textContent.trim())) return;
      call(API + "/delete", {}).then(function () { say(""); return load(); }).catch(function (e) { say("", e.message); });
    });
    load();
  }

  const api = { sizeText: sizeText, partSize: partSize, passwordsMatch: passwordsMatch };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  if (typeof document !== "undefined") {
    if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start);
    else start();
  }
})(typeof window !== "undefined" ? window : globalThis);
