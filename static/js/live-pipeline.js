"use strict";
// "✨ After the session" on the session page (GM): one server job that waits for the transcription, cleans the transcript, optionally labels table talk, writes the recap
// (the existing background recap job) and optionally pins a note in the Campaign Room. The page only starts it and follows it; closing the page does not stop it.
// The pure part (describe, pollDelay, requestBody) runs under Node: rust/nd-gateway/tests/live_pipeline.js.
(function (root) {
  const STOPPED = ['interrupted', 'error', 'cancelled'];
  const PHASES = { wait: 'Waiting for the transcription', clean: 'Cleaning the transcript', classify: 'Labelling the segments', recap: 'Writing the recap', room: 'Saving the Campaign Room note' };
  const n = (v) => (Number.isFinite(Number(v)) ? Number(v) : 0);

  // How a run the server reports (GET /api/sessions/<id>/live/pipeline) is shown
  function describe(run) {
    if (!run) return { state: 'idle', running: false, canCancel: false, canContinue: false, line: '', progress: null, names: [], hasCleaned: false, jobId: null, error: '' };
    const running = run.status === 'running';
    const total = n(run.total), done = n(run.done);
    const progress = running && total > 0 ? { done, total } : null;
    let line;
    if (running) {
      const base = PHASES[run.phase] || 'Working';
      line = base + (progress ? ' · ' + done + ' of ' + total : '') + (run.note ? ' · ' + run.note : '');
    } else if (run.status === 'done') {
      const bits = ['Done'];
      if (n(run.cleaned_chars) > 0) bits.push('cleaned transcript ready');
      if (n(run.duplicates_dropped) > 0) bits.push(n(run.duplicates_dropped) + ' repeated passage' + (n(run.duplicates_dropped) === 1 ? '' : 's') + ' left out');
      if (n(run.labelled) > 0) bits.push(n(run.labelled) + ' segment' + (n(run.labelled) === 1 ? '' : 's') + ' labelled');
      if (run.job_id) bits.push('recap job #' + run.job_id + ' finished');
      if (run.room_note) bits.push('note pinned in the Campaign Room');
      line = bits.join(' · ');
    } else if (run.status === 'cancelled') {
      line = 'Cancelled' + (n(run.done) || run.phase ? ' during: ' + (PHASES[run.phase] || run.phase).toLowerCase() : '') + '. Continue picks up where it stopped.';
    } else if (run.status === 'interrupted') {
      line = 'Stopped by a server restart. Continue picks up where it stopped.';
    } else {
      line = 'Stopped: ' + (run.error || 'something went wrong') + (run.job_id ? ' (recap job #' + run.job_id + ')' : '');
    }
    const names = (run.names_to_check || []).map((p) => ({ heard: String(p[0]), name: String(p[1]) }));
    return { state: running ? 'running' : run.status, running, canCancel: running, canContinue: STOPPED.includes(run.status), line, progress, names, hasCleaned: n(run.cleaned_chars) > 0, jobId: run.job_id || null, error: run.status === 'error' ? run.error || '' : '' };
  }

  // Seconds between two asks: quick while it works with the page in front, slow in a hidden tab, never while it is over
  function pollDelay(run, hidden) {
    if (!run || run.status !== 'running') return 0;
    return hidden ? 10000 : 3000;
  }

  // What POST sends: the choices of the box (the model comes from the page's recap model picker)
  function requestBody(choices) {
    const c = choices || {};
    return { clean: c.clean !== false, classify: !!c.classify, recap: c.recap !== false, room_note: !!c.room_note, recap_skip_table_talk: !!c.skipTable, model: c.model || '' };
  }

  const core = { describe, pollDelay, requestBody, PHASES };
  root.ndLivePipeline = core;
  if (typeof module !== 'undefined' && module.exports) module.exports = core;
  if (typeof document === 'undefined') return;

  // ── the box ──
  function el(tag, props, text) {
    const x = document.createElement(tag);
    Object.keys(props || {}).forEach((k) => { if (k === 'style') x.style.cssText = props[k]; else x.setAttribute(k, props[k]); });
    if (text != null) x.textContent = text;
    return x;
  }

  core.mount = function mount(sessionId) {
    const box = document.getElementById('live-pipeline');
    if (!box) return;
    const url = '/api/sessions/' + sessionId + '/live/pipeline';
    const checks = {};
    const row = el('div', { style: 'display:flex;gap:.9rem;flex-wrap:wrap;align-items:center;font-size:.8rem;margin-bottom:.5rem' });
    [['clean', 'Clean the transcript', true, 'Leaves out passages that repeat the one before (the seam between two chunks). Your original transcript is never changed.'],
      ['recap', 'Write the recap', true, 'Starts the same background recap job as "Summarize in the background", on the cleaned text.'],
      ['classify', 'Label table talk (AI guess)', false, 'A model labels each passage as in character, table talk or rules. Labels you set yourself are never changed.'],
      ['skipTable', 'Leave table talk out of the recap', false, 'Only for passages labelled table talk. Unlabelled passages stay in.'],
      ['room_note', 'Pin a note in the Campaign Room', false, 'A GM-only note with the names to check and your bookmarks.']].forEach((c) => {
      const l = el('label', { style: 'display:flex;align-items:center;gap:.3rem', title: c[3] });
      const i = el('input', { type: 'checkbox', style: 'width:auto' });
      i.checked = c[2];
      checks[c[0]] = i;
      l.appendChild(i); l.appendChild(document.createTextNode(c[1]));
      row.appendChild(l);
    });
    const bar = el('div', { style: 'display:flex;gap:.6rem;flex-wrap:wrap;align-items:center;margin-bottom:.5rem' });
    const startBtn = el('button', { type: 'button', id: 'live-pipeline-start', class: 'ai-recap-btn' }, '✨ Start');
    const cancelBtn = el('button', { type: 'button', id: 'live-pipeline-cancel', class: 'ai-recap-btn', style: 'display:none' }, 'Cancel');
    const contBtn = el('button', { type: 'button', id: 'live-pipeline-continue', class: 'ai-recap-btn', style: 'display:none' }, 'Continue');
    const dl = el('a', { id: 'live-pipeline-download', class: 'ai-recap-btn', href: url + '/cleaned.md', style: 'display:none;text-decoration:none' }, '⬇ Download cleaned transcript');
    bar.appendChild(startBtn); bar.appendChild(cancelBtn); bar.appendChild(contBtn); bar.appendChild(dl);
    const line = el('div', { id: 'live-pipeline-line', 'aria-live': 'polite', style: 'font-size:.82rem;color:var(--text)' });
    const prog = el('progress', { style: 'width:100%;display:none;margin:.3rem 0', max: '100', value: '0' });
    const names = el('div', { id: 'live-pipeline-names', style: 'font-size:.8rem;margin-top:.4rem' });
    box.appendChild(row); box.appendChild(bar); box.appendChild(line); box.appendChild(prog); box.appendChild(names);

    let timer = null, lastStatus = null, ready = false;
    const title0 = document.title;

    function draw(data) {
      const run = data && data.run;
      const d = describe(run);
      line.textContent = d.line || (data && data.segments === 0 ? 'Nothing has been recorded yet.' : '');
      prog.style.display = d.progress ? '' : 'none';
      if (d.progress) { prog.max = d.progress.total; prog.value = d.progress.done; }
      startBtn.style.display = d.running ? 'none' : '';
      cancelBtn.style.display = d.canCancel ? '' : 'none';
      contBtn.style.display = d.canContinue ? '' : 'none';
      dl.style.display = d.hasCleaned ? '' : 'none';
      names.textContent = '';
      if (d.names.length) {
        names.appendChild(el('strong', null, 'Names to check'));
        names.appendChild(document.createTextNode(' (the speech model may have misspelt them; nothing was changed): '));
        names.appendChild(document.createTextNode(d.names.map((p) => p.heard + ' → ' + p.name).join('; ')));
      }
      // finished while this page is open: a desktop notification (when it was already allowed) and the tab title
      if (ready && lastStatus === 'running' && run && run.status !== 'running') {
        const msg = run.status === 'done' ? 'The post-session pipeline is done.' : 'The post-session pipeline stopped: ' + (run.error || run.status);
        document.title = '✨ ' + msg;
        window.addEventListener('focus', () => { document.title = title0; }, { once: true });
        try { if ('Notification' in window && Notification.permission === 'granted') new Notification('Neon & Dragons', { body: msg }); } catch (e) { /* optional */ }
        try { if (window.sessionAudioJobs && sessionAudioJobs.refreshList) sessionAudioJobs.refreshList(); } catch (e) { /* optional */ }
      }
      lastStatus = run ? run.status : null;
      ready = true;
      const delay = pollDelay(run, document.hidden);
      clearTimeout(timer);
      if (delay) timer = setTimeout(refresh, delay);
    }

    async function refresh() {
      try {
        const r = await fetch(url);
        if (r.ok) draw(await r.json());
        else if (r.status === 404 || r.status === 403) box.style.display = 'none';
      } catch (e) { clearTimeout(timer); timer = setTimeout(refresh, 10000); }
    }
    async function post(path, body) {
      try {
        const r = await fetch(path, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body || {}) });
        const d = await r.json().catch(() => ({}));
        if (!r.ok) { line.textContent = 'Could not: ' + (d.detail || ('error ' + r.status)); return; }
        draw(d.run ? { run: d.run } : d);
        refresh();
      } catch (e) { line.textContent = 'Could not reach the server.'; }
    }
    startBtn.addEventListener('click', () => {
      try { if ('Notification' in window && Notification.permission === 'default') Notification.requestPermission(); } catch (e) { /* optional */ }
      const sel = document.getElementById('audio-bgjob-model');
      post(url, requestBody({ clean: checks.clean.checked, classify: checks.classify.checked, recap: checks.recap.checked, room_note: checks.room_note.checked, skipTable: checks.skipTable.checked, model: sel ? sel.value : '' }));
    });
    cancelBtn.addEventListener('click', () => post(url + '/cancel'));
    contBtn.addEventListener('click', () => post(url, { continue: true }));
    document.addEventListener('visibilitychange', () => { if (!document.hidden && lastStatus === 'running') refresh(); });
    refresh();
  };
})(typeof window !== 'undefined' ? window : globalThis);
