/* The Automatic backups page (GM). Labels are written as whole text nodes so that the interface translation finds them. */
(function (root) {
  "use strict";
  const API = "/api/backups/auto";

  function sizeText(bytes) {
    const n = Number(bytes) || 0;
    if (n >= 1073741824) return (n / 1073741824).toFixed(1) + " GB";
    if (n >= 1048576) return (n / 1048576).toFixed(1) + " MB";
    if (n >= 1024) return Math.round(n / 1024) + " KB";
    return n + " B";
  }
  /* what a partial backup is, in words */
  function partial(content) {
    if (content === "av") return "Only video, audio and recordings, with the database.";
    return content === "data" ? "Database and text only." : "Without video, audio and recordings.";
  }
  /* what a set of choices covers together: whether every file goes somewhere, and whether video and audio go while the pictures go nowhere */
  function covered(contents) {
    const has = function (c) { return contents.indexOf(c) >= 0; };
    return { complete: has("all") || (has("no_av") && has("av")), picturesMissing: has("av") && !has("all") && !has("no_av") };
  }
  /* what one destination's latest run is shown as: [label, detail, is it bad] */
  function lastRun(last) {
    if (!last || !last.at) return [["Not backed up yet.", "", false]];
    const when = new Date(last.at * 1000).toLocaleString();
    const out = [];
    if (last.ok && last.degraded) {
      out.push(["Last backup is incomplete:", when, true]);
      out.push(["No old backups were removed.", "", true]);
    } else if (last.ok) {
      out.push(["Last backup succeeded:", when, false]);
      if (last.content && last.content !== "all") {
        out.push(["Partial backup:", "", true]);
        out.push([partial(last.content), "", true]);
        out.push(["Files left out:", last.omitted_files + " (" + sizeText(last.omitted_bytes) + ")", true]);
      } else {
        out.push(["Everything is backed up.", "", false]);
      }
      // processed_bytes counts a file once per snapshot (whole server, then each world), so it is not shown next to what was stored
      out.push(["New data stored:", sizeText(last.added_bytes), false]);
    } else {
      out.push(["Last backup failed:", when, true]);
      out.push(["", last.error, true]);
      if (last.last_success) out.push(["Last successful backup:", new Date(last.last_success * 1000).toLocaleString(), false]);
    }
    if (typeof last.free_bytes === "number") out.push(["Free there:", sizeText(last.free_bytes), false]);
    if (last.warning) out.push(["Warning:", last.warning, true]);
    if (last.check_error) out.push(["The integrity check failed:", last.check_error, true]);
    else if (last.check_at) out.push(["Last integrity check passed:", new Date(last.check_at * 1000).toLocaleDateString(), false]);
    return out;
  }

  const DAYS = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
  /* what a destination does differently from the shared schedule and retention: [label, data] */
  function ownRules(d) {
    const out = [];
    const s = d.schedule;
    if (s) {
      const hour = String(s.hour).padStart(2, "0") + ":00";
      if (s.mode === "daily") out.push(["Own schedule: every day", hour]);
      else if (s.mode === "weekly") out.push(["Own schedule: every week", hour], [DAYS[s.weekday] || DAYS[0], ""]);
      else out.push(["Own schedule: off", ""]);
    }
    if (d.keep) out.push(["Own retention (daily / weekly / monthly):", d.keep.daily + " / " + d.keep.weekly + " / " + d.keep.monthly]);
    return out;
  }

  function start() {
    const $ = function (id) { return document.getElementById(id); };
    const form = $("ab-form");
    if (!form) return;
    let data = null;
    let editing = null;
    let shown = null;
    let timer = null;
    let settingsFilled = false;

    function el(tag, text, cls) {
      const e = document.createElement(tag);
      if (text !== undefined) e.textContent = text;
      if (cls) e.className = cls;
      return e;
    }
    /* a translatable label followed by data that is never translated */
    function line(label, value, bad) {
      const p = el("p", undefined, bad ? "ab-warn" : "ab-dim");
      if (label) p.appendChild(el("span", label));
      if (value) {
        const v = el("span", (label ? " " : "") + value);
        v.setAttribute("translate", "no");
        p.appendChild(v);
      }
      return p;
    }
    function button(label, cls, onClick) {
      const b = el("button", label, cls || "btn-secondary");
      b.type = "button";
      b.addEventListener("click", onClick);
      return b;
    }
    function call(path, body) {
      const init = { credentials: "same-origin" };
      if (body !== undefined) {
        init.method = "POST";
        init.headers = { "Content-Type": "application/json" };
        init.body = JSON.stringify(body);
      }
      return fetch(API + path, init).then(function (r) {
        return r.json().catch(function () { return {}; }).then(function (j) {
          if (!r.ok) throw new Error(j.detail || "The request failed");
          return j;
        });
      });
    }
    function say(id, text, bad) {
      const e = $(id);
      e.textContent = text || "";
      e.className = bad ? "ab-warn" : "ab-dim";
    }

    /* ── the form ── */
    function fields() {
      const kind = $("ab-kind").value;
      const spec = data && data.kinds.find(function (k) { return k.id === kind; });
      const box = $("ab-fields");
      box.textContent = "";
      (spec ? spec.fields : []).forEach(function (f) {
        const label = el("label");
        label.appendChild(el("span", f.label));
        const long = f.key === "token" || f.key === "key_pem" || f.key === "section";
        const input = document.createElement(long ? "textarea" : "input");
        if (long) input.rows = f.key === "token" ? 4 : 7;
        else input.type = f.secret ? "password" : "text";
        input.name = "field:" + f.key;
        input.setAttribute("autocomplete", f.secret ? "new-password" : "off");
        input.setAttribute("spellcheck", "false");
        input.setAttribute("data-nd-paste", "off");
        if (editing) {
          if (editing.fields[f.key]) input.value = editing.fields[f.key];
          if (editing.secrets_saved.indexOf(f.key) >= 0) input.placeholder = "Saved. Leave empty to keep it";
        }
        label.appendChild(input);
        box.appendChild(label);
      });
      document.querySelectorAll(".ab-help").forEach(function (h) { h.hidden = h.getAttribute("data-help") !== kind; });
      $("ab-find").hidden = ["smb", "sftp", "webdav"].indexOf(kind) < 0;
      $("ab-found").textContent = "";
      $("ab-same").hidden = true;
      say("ab-find-message", "");
      if (!$("ab-find").hidden) networks();
      if (kind === "smb") {
        const list = button("List shares", "btn-secondary", shares);
        const ul = el("ul", undefined, "ab-list");
        ul.id = "ab-shares";
        box.appendChild(list);
        box.appendChild(ul);
      }
      $("ab-path-label").textContent = kind === "local" ? "Folder on this server" : "Folder on the destination";
      form.elements.path.placeholder = kind === "local" ? "/backups/nd-world" : kind === "smb" ? "share/nd-world-backup" : "nd-world-backup";
    }
    /* ── finding PCs and NASes ── */
    let asked = false;
    function networks() {
      if (asked) return;
      asked = true;
      call("/discover").then(function (j) {
        const list = $("ab-subnets");
        list.textContent = "";
        j.subnets.forEach(function (s) { const o = el("option"); o.value = s; list.appendChild(o); });
        if (!$("ab-subnet").value && j.subnets.length) $("ab-subnet").value = j.subnets[0];
      }).catch(function () { asked = false; });
    }
    function field(key) { return form.querySelector('#ab-fields [name="field:' + key + '"]'); }
    function pick(f) {
      Object.keys(f.fields).forEach(function (k) { const i = field(k); if (i) i.value = f.fields[k]; });
      if (!form.elements.name.value) form.elements.name.value = f.name || f.address;
      $("ab-same").hidden = !f.same_machine;
      const next = field("user");
      if (next) next.focus();
    }
    $("ab-find-go").addEventListener("click", function () {
      const kind = $("ab-kind").value;
      $("ab-found").textContent = "";
      $("ab-find-go").disabled = true;
      say("ab-find-message", "Searching. This can take half a minute.");
      call("/discover", { kind: kind, subnet: $("ab-subnet").value }).then(function (j) {
        if ($("ab-kind").value !== kind) return;
        say("ab-find-message", !j.found.length ? "Nothing was found. Check the network, or type the address yourself." : j.complete ? "" : "The search ran out of time. Not every address was tried.");
        j.found.forEach(function (f) {
          const li = el("li");
          const name = el("strong", f.name || f.address);
          name.setAttribute("translate", "no");
          li.appendChild(name);
          li.appendChild(line("", f.address + ":" + f.port + " · " + f.service));
          if (f.note === "password") li.appendChild(line("Possibly: it asks for a password before saying what it is.", ""));
          if (f.note === "certificate") li.appendChild(line("Possibly: its certificate is not trusted, so the connection may fail.", "", true));
          if (f.same_machine) li.appendChild(line("This is the machine nd-world runs on.", "", true));
          li.appendChild(button("Use this", "btn-secondary", function () { pick(f); }));
          $("ab-found").appendChild(li);
        });
      }).catch(function (e) { say("ab-find-message", e.message, true); })
        .then(function () { $("ab-find-go").disabled = false; });
    });
    function shares() {
      const value = function (k) { const i = field(k); return i ? i.value : ""; };
      const ul = $("ab-shares");
      ul.textContent = "";
      say("ab-find-message", "Searching. This can take half a minute.");
      call("/shares", { host: value("host"), user: value("user"), pass: value("pass"), domain: value("domain"), port: value("port") }).then(function (j) {
        say("ab-find-message", j.shares.length ? "Choose a share; the backup goes into a folder in it." : "No shares were listed.");
        j.shares.forEach(function (s) {
          const li = el("li");
          const b = button(s, "btn-secondary", function () { form.elements.path.value = s + "/nd-world-backup"; });
          b.setAttribute("translate", "no");
          li.appendChild(b);
          ul.appendChild(li);
        });
      }).catch(function (e) { say("ab-find-message", e.message, true); });
    }

    /* ── what a destination receives ── */
    let sizes = null;
    function content() {
      const chosen = $("ab-content").value;
      document.querySelectorAll("#ab-form [data-content]").forEach(function (h) { h.hidden = h.getAttribute("data-content") !== chosen; });
      $("ab-estimate").hidden = !sizes;
      if (sizes) $("ab-estimate-size").textContent = sizeText(sizes[chosen]);
      $("ab-content-changed").hidden = !editing || editing.content === chosen;
    }
    $("ab-content").addEventListener("change", content);
    function worlds() {
      const chosen = $("ab-worlds").value;
      $("ab-worlds-off").hidden = !(chosen === "no" || (chosen === "" && data && !data.worlds));
    }
    $("ab-worlds").addEventListener("change", worlds);
    function own() {
      const mode = $("ab-own-mode").value;
      $("ab-own-hour").hidden = mode !== "daily" && mode !== "weekly";
      $("ab-own-day").hidden = mode !== "weekly";
      $("ab-own-numbers").hidden = $("ab-own-keep").value !== "own";
    }
    $("ab-own-mode").addEventListener("change", own);
    $("ab-own-keep").addEventListener("change", function () {
      // start from the shared numbers, so that nothing is removed by an empty field
      if (data && $("ab-own-keep").value === "own" && !(editing && editing.keep)) fillKeep(data.keep);
      own();
    });
    function fillKeep(keep) {
      form.elements.own_daily.value = keep.daily;
      form.elements.own_weekly.value = keep.weekly;
      form.elements.own_monthly.value = keep.monthly;
    }

    function edit(d) {
      editing = d;
      form.reset();
      $("ab-kind").value = d ? d.kind : "dropbox";
      $("ab-kind").disabled = !!d;
      $("ab-form-title").textContent = d ? "Change a destination" : "Add a destination";
      $("ab-cancel").hidden = !d;
      if (d) {
        form.elements.name.value = d.name;
        form.elements.path.value = d.path;
        form.elements.encrypted.checked = d.encrypted;
        form.elements.enabled.checked = d.enabled;
        form.elements.content.value = d.content;
        form.elements.worlds.value = d.worlds === true ? "yes" : d.worlds === false ? "no" : "";
        form.elements.tight.checked = d.tight;
        if (d.schedule) {
          form.elements.own_mode.value = d.schedule.mode;
          form.elements.own_hour.value = d.schedule.hour;
          form.elements.own_weekday.value = d.schedule.weekday;
        }
        if (d.keep) {
          form.elements.own_keep.value = "own";
          fillKeep(d.keep);
        }
      }
      own();
      worlds();
      $("ab-plain-warning").hidden = form.elements.encrypted.checked;
      content();
      fields();
      $("ab-same").hidden = !(d && d.same_machine);
    }
    $("ab-kind").addEventListener("change", fields);
    form.elements.encrypted.addEventListener("change", function () { $("ab-plain-warning").hidden = form.elements.encrypted.checked; });
    $("ab-cancel").addEventListener("click", function () { edit(null); say("ab-form-message", ""); });
    form.addEventListener("submit", function (ev) {
      ev.preventDefault();
      const body = {
        id: editing ? editing.id : "", kind: $("ab-kind").value, name: form.elements.name.value, path: form.elements.path.value,
        content: form.elements.content.value, worlds: form.elements.worlds.value === "" ? null : form.elements.worlds.value === "yes", tight: form.elements.tight.checked, encrypted: form.elements.encrypted.checked, enabled: form.elements.enabled.checked, passphrase: form.elements.passphrase.value, fields: {},
      };
      const e = form.elements;
      body.schedule = e.own_mode.value === "" ? null : { mode: e.own_mode.value, hour: e.own_hour.value, weekday: e.own_weekday.value };
      body.keep = e.own_keep.value === "" ? null : { daily: e.own_daily.value, weekly: e.own_weekly.value, monthly: e.own_monthly.value };
      form.querySelectorAll("#ab-fields [name]").forEach(function (i) { body.fields[i.name.slice(6)] = i.value; });
      say("ab-form-message", "Saving");
      call("/destinations", body).then(function () {
        edit(null);
        say("ab-form-message", "Saved. Now press Test connection.");
        return load();
      }).catch(function (e) { say("ab-form-message", e.message, true); });
    });

    /* ── destinations ── */
    function destinations() {
      const list = $("ab-list");
      list.textContent = "";
      $("ab-none").hidden = data.destinations.length > 0;
      data.destinations.forEach(function (d) {
        const li = el("li");
        const name = el("strong", d.name);
        name.setAttribute("translate", "no");
        li.appendChild(name);
        li.appendChild(line("", d.kind + " · " + d.path));
        if (!d.encrypted) li.appendChild(line("Not encrypted", "", true));
        if (d.same_machine) li.appendChild(line("On the machine nd-world runs on: this copy is lost with it.", "", true));
        if (d.content !== "all") li.appendChild(line(partial(d.content), "", true));
        if (!d.enabled) li.appendChild(line("Not part of scheduled backups", ""));
        ownRules(d).forEach(function (row) { li.appendChild(line(row[0], row[1])); });
        lastRun(d.last).forEach(function (row) { li.appendChild(line(row[0], row[1], row[2])); });
        const note = el("p", "", "ab-dim ab-test");
        note.setAttribute("role", "status");
        li.appendChild(button("Test connection", "btn-secondary", function () {
          note.className = "ab-dim ab-test";
          note.textContent = "Testing";
          call("/destinations/" + d.id + "/test", {}).then(function (j) {
            note.textContent = j.message;
            if (typeof j.free_bytes === "number") {
              note.appendChild(line("Free there:", sizeText(j.free_bytes)));
              if (j.warning) note.appendChild(line("Warning:", j.warning, true));
            }
            if (!j.ok) note.className = "ab-warn ab-test";
          }).catch(function (e) { note.textContent = e.message; note.className = "ab-warn ab-test"; });
        }));
        li.appendChild(button("Back up now", "btn-secondary", function () { run(d.id); }));
        li.appendChild(button("Show backups", "btn-secondary", function () { snapshots(d); }));
        li.appendChild(button("Change", "btn-secondary", function () { edit(d); form.scrollIntoView(); }));
        const remove = button("Remove", "btn-secondary", function () {
          if (!remove.dataset.armed) {
            remove.dataset.armed = "1";
            remove.textContent = "Press again to remove";
            note.textContent = "The backups stored there are not deleted.";
            return;
          }
          call("/destinations/" + d.id + "/delete", {}).then(load).catch(function (e) { note.textContent = e.message; });
        });
        li.appendChild(remove);
        li.appendChild(note);
        list.appendChild(li);
      });
    }

    function run(id) {
      call("/run", { destination: id || "" }).then(load).catch(function (e) { say("ab-result", e.message, true); });
    }
    $("ab-run").addEventListener("click", function () { run(""); });
    $("ab-identity").addEventListener("click", function () {
      call("/identity", {}).then(load).catch(function (e) { say("ab-result", e.message, true); });
    });

    /* ── restore ── */
    function restore(d, s, action) {
      say("ab-snapshots-message", "Starting");
      call("/destinations/" + d.id + "/restore", { snapshot: s.id, action: action, confirm: $("ab-confirm").value }).then(function () {
        say("ab-snapshots-message", "Started. Watch the status at the top of the page.");
        return load();
      }).catch(function (e) { say("ab-snapshots-message", e.message, true); });
    }
    function snapshots(d) {
      shown = d;
      $("ab-snapshots-card").hidden = false;
      $("ab-snapshots-name").textContent = d.name;
      $("ab-snapshots").textContent = "";
      say("ab-snapshots-message", "Loading");
      $("ab-snapshots-card").scrollIntoView();
      call("/destinations/" + d.id + "/snapshots").then(function (j) {
        if (shown !== d) return;
        say("ab-snapshots-message", j.snapshots.length ? "" : "No backups there yet.");
        j.snapshots.forEach(function (s) {
          const li = el("li");
          li.appendChild(el("strong", s.kind === "full" ? "Whole server" : "World"));
          if (s.world) li.appendChild(line("", s.world.slug));
          if (s.content !== "all") {
            li.appendChild(line("Partial backup:", "", true));
            li.appendChild(line(partial(s.content), "", true));
            li.appendChild(line("Restoring keeps the files this server has. Files it does not have cannot come from this backup.", ""));
          }
          if (s.server === "other") li.appendChild(line("Made by another server:", s.server_id, true));
          if (s.server === "unnamed") li.appendChild(line("Made before servers had their own names.", ""));
          li.appendChild(line("", new Date(s.time).toLocaleString()));
          if (s.kind === "full") {
            li.appendChild(button("Restore the whole server", "btn-secondary", function () { restore(d, s, "full"); }));
            li.appendChild(button("Add files from this backup", "btn-secondary", function () { restore(d, s, "add_files"); }));
          } else {
            li.appendChild(button("Prepare import file", "btn-secondary", function () { restore(d, s, "world_download"); }));
            li.appendChild(button("Restore as a new world", "btn-primary", function () { restore(d, s, "world_import"); }));
          }
          $("ab-snapshots").appendChild(li);
        });
      }).catch(function (e) { say("ab-snapshots-message", e.message, true); });
    }

    /* ── status ── */
    function result(job) {
      const box = $("ab-result");
      box.textContent = "";
      if (!job || job.kind === "settings" || job.kind === "test") return;
      const r = job.result || {};
      /* after a restore from a partial backup */
      const lacking = function () {
        if (!r.content || r.content === "all") return;
        box.appendChild(line("This restore came from a partial backup.", "", true));
        box.appendChild(line("Files not in the backup:", String(r.omitted), true));
        box.appendChild(line("Of those, not on this server:", String(r.missing), r.missing > 0));
      };
      if (!job.ok) {
        box.appendChild(line("The last job failed:", job.error, true));
        return;
      }
      if (job.kind === "backup") {
        const degraded = (r.destinations || []).some(function (d) { return d.degraded || d.shared_identity; });
        box.appendChild(line(degraded ? "The backup finished with problems. See the destinations below." : "The backup finished.", "", degraded));
        if ((r.destinations || []).some(function (d) { return d.content && d.content !== "all"; })) box.appendChild(line("Some destinations received a partial backup.", "", true));
      } else if (job.kind === "restore_full") {
        box.appendChild(line("The restore is staged. Restart the server to apply it.", ""));
        lacking();
      } else if (job.kind === "add_files") {
        box.appendChild(line("Files added:", String(r.added)));
        box.appendChild(line("Already on this server, left as they are:", String(r.present)));
        if (r.failed > 0) box.appendChild(line("Files that could not be added:", String(r.failed), true));
      } else if (job.kind === "world_download") {
        const a = el("a", "Download the import file", "btn-primary");
        a.href = API + "/download/" + encodeURIComponent(r.download);
        box.appendChild(a);
        box.appendChild(line("Import it on the Worlds page into a world of your choice. It holds the entries and their pictures.", ""));
        lacking();
        if (r.missing > 0) box.appendChild(line("Pictures that are not on this server are not in the file. An import keeps the pictures the entries already have.", ""));
      } else if (job.kind === "world_import" && r.world) {
        box.appendChild(line("A new world was made:", r.world.name));
        lacking();
        const a = el("a", "Open the new world", "btn-secondary");
        a.href = "/?w=" + encodeURIComponent(r.world.slug);
        box.appendChild(a);
        const list = function (label, counts) {
          const text = Object.keys(counts || {}).map(function (k) { return k + " " + counts[k]; }).join(", ");
          if (text) box.appendChild(line(label, text));
        };
        list("Restored:", r.imported);
        list("Not restored into the new world:", r.not_imported);
        if (r.links_cleared) box.appendChild(line("Pictures or files that are not this world's own, left empty:", String(r.links_cleared)));
        if (r.files_pending) box.appendChild(line("Some files could not be put in place yet. Restart the server to finish.", "", true));
        box.appendChild(line("Nobody was made a member of the new world. Add players on the Worlds page.", ""));
      }
    }
    function fillSettings() {
      const f = $("ab-settings").elements;
      f.mode.value = data.schedule.mode;
      f.hour.value = data.schedule.hour;
      f.weekday.value = data.schedule.weekday;
      f.daily.value = data.keep.daily;
      f.weekly.value = data.keep.weekly;
      f.monthly.value = data.keep.monthly;
      f.check_days.value = data.check_days;
      f.worlds.checked = data.worlds;
      f.skip_previews.checked = data.skip_previews;
    }
    function render() {
      $("ab-tools").hidden = data.tools.restic && data.tools.rclone;
      const busy = !!data.job;
      $("ab-job").hidden = !busy;
      $("ab-run").disabled = busy || !data.destinations.length;
      if (busy) {
        $("ab-job-step").textContent = data.job.step;
        $("ab-job-dest").textContent = data.job.destination || "";
        $("ab-result").textContent = "";
      } else {
        result(data.last_job);
      }
      $("ab-restore-waiting").hidden = !data.restore_waiting;
      const scheduled = data.destinations.filter(function (d) { return d.enabled && !(d.schedule && d.schedule.mode === "off"); });
      const gaps = covered(scheduled.map(function (d) { return d.content; }));
      $("ab-no-complete").hidden = !scheduled.length || gaps.complete;
      $("ab-av-alone").hidden = !covered(data.destinations.map(function (d) { return d.content; })).picturesMissing;
      $("ab-shared").hidden = !data.destinations.some(function (d) { return d.last && d.last.shared_identity; });
      const p = data.passphrase;
      $("ab-pass-done").hidden = !p.confirmed;
      $("ab-pass-new").hidden = p.confirmed || p.exists;
      $("ab-pass-show").hidden = p.confirmed || !p.exists;
      $("ab-pass-value").textContent = p.value || "";
      $("ab-confirm-name").textContent = data.confirm_name;
      if (!settingsFilled) { settingsFilled = true; fillSettings(); }
    }
    function load() {
      return call("").then(function (j) {
        const first = !data;
        const changed = !data || JSON.stringify(data.destinations) !== JSON.stringify(j.destinations);
        data = j;
        render();
        if (changed) destinations();
        if (first) {
          fields();
          content();
          // a walk over the files: asked once
          call("/estimate").then(function (e) { sizes = e; content(); }).catch(function () {});
        }
        root.clearTimeout(timer);
        if (data.job) timer = root.setTimeout(load, 1500);
      }).catch(function (e) { say("ab-result", e.message, true); });
    }

    $("ab-pass-make").addEventListener("click", function () {
      call("/passphrase", {}).then(load).catch(function (e) { say("ab-result", e.message, true); });
    });
    $("ab-pass-saved").addEventListener("change", function () { $("ab-pass-confirm").disabled = !$("ab-pass-saved").checked; });
    $("ab-pass-confirm").addEventListener("click", function () {
      call("/passphrase/confirm", { saved: true }).then(load).catch(function (e) { say("ab-result", e.message, true); });
    });
    $("ab-settings").addEventListener("submit", function (ev) {
      ev.preventDefault();
      const f = $("ab-settings").elements;
      call("/settings", {
        schedule: { mode: f.mode.value, hour: f.hour.value, weekday: f.weekday.value },
        keep: { daily: f.daily.value, weekly: f.weekly.value, monthly: f.monthly.value },
        check_days: f.check_days.value, worlds: f.worlds.checked, skip_previews: f.skip_previews.checked,
      }).then(function () { say("ab-settings-message", "Saved."); return load(); })
        .catch(function (e) { say("ab-settings-message", e.message, true); });
    });
    load();
  }

  const api = { ownRules: ownRules, covered: covered, sizeText: sizeText, lastRun: lastRun, partial: partial };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  if (typeof document !== "undefined") {
    if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start);
    else start();
  }
})(typeof window !== "undefined" ? window : globalThis);
