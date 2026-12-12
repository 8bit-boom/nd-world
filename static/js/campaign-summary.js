"use strict";
// The pure part of the Campaign Room's "✨ Campaign summary": how the run the server reports (GET /api/campaign-room/<id>/summary) is shown, whether the
// box comes back when the page is opened, how often to ask again, and what is sent. session-room.js draws the box. Run under Node by tests/campaign_summary.js.
(function (root) {
  const DAY = 24 * 3600;
  const STOPPED = ['interrupted', 'error', 'cancelled'];

  // What can be written from the same notes (the key the server takes as `kind`, and the note's title)
  const KINDS = [['overview', 'Campaign Summary'], ['threads', 'Open Threads'], ['npcs', 'NPC Cheat Sheet'], ['secrets', 'Secrets']];
  const kindTitle = (kind) => { const k = KINDS.find((x) => x[0] === kind); return k ? k[1] : KINDS[0][1]; };
  // null for the overview (its words are the old ones), else the kind's own name
  const kindLabel = (run) => (run && run.kind && run.kind !== 'overview' ? kindTitle(run.kind) : null);

  const n = (v) => (Number.isFinite(Number(v)) ? Number(v) : 0);

  // 0-100: reading the chunks is most of the work, merging and writing the rest
  function percent(run) {
    if (!run) return 0;
    if (run.status === 'done') return 100;
    const total = n(run.total_chunks), done = n(run.done_chunks);
    const read = total > 0 ? Math.min(1, done / total) : 0;
    if (run.phase === 'saving') return 98;
    if (run.phase === 'writing') return 92;
    if (run.phase === 'merging') {
      const mt = n(run.merge_total), md = n(run.merge_done);
      return Math.round(80 + 10 * (mt > 0 ? Math.min(1, md / mt) : 0));
    }
    return Math.round(5 + 75 * read);
  }

  // "1 min 20 s"
  function elapsedText(sec) {
    sec = Math.max(0, Math.round(n(sec)));
    if (sec < 60) return sec + ' s';
    const m = Math.floor(sec / 60), s = sec % 60;
    return m + ' min' + (s ? ' ' + s + ' s' : '');
  }

  // The words of the current step
  function stepText(run) {
    if (!run) return '';
    const total = n(run.total_chunks), done = n(run.done_chunks);
    switch (run.phase) {
      case 'merging': return 'Merging the notes: round ' + n(run.merge_round) + (n(run.merge_total) ? ', group ' + Math.min(n(run.merge_done) + 1, n(run.merge_total)) + ' of ' + n(run.merge_total) : '');
      case 'writing': return 'Writing the ' + (kindLabel(run) || 'Campaign Summary');
      case 'saving': return 'Saving the summary';
      default:
        if (total <= 0) return 'Preparing';
        return 'Reading part ' + Math.min(done + 1, total) + ' of ' + total;
    }
  }

  // Everything the box shows for a run.
  function describe(run) {
    if (!run) return { visible: false };
    const total = n(run.total_chunks), done = n(run.done_chunks);
    const running = run.status === 'running';
    const stopped = STOPPED.indexOf(run.status) >= 0;
    const d = {
      visible: true, status: run.status, percent: percent(run), running,
      canCancel: running, canContinue: stopped && run.resumable !== false, canRestart: !running,
      progress: total > 0 ? done + ' of ' + total + ' chunks' : '',
      reused: n(run.reused_chunks) > 0 || n(run.reused_merges) > 0 ? n(run.reused_chunks) + ' reused from the saved work' + (n(run.reused_merges) > 0 ? ' (and ' + n(run.reused_merges) + ' merge(s))' : '') : '',
      link: run.status === 'done' && run.entity_url ? { href: run.entity_url, text: kindLabel(run) ? 'Open the ' + kindLabel(run) : 'Open the summary' } : null,
      skipped: Array.isArray(run.skipped) ? run.skipped : [],
      meta: [run.detail ? run.detail + ' detail' : '', run.language || '', n(run.pins) ? n(run.pins) + ' pinned things' : '', run.media === false ? 'without media text' : ''].filter(Boolean).join(' · '),
    };
    if (running) {
      d.title = 'Writing the ' + (kindLabel(run) || 'Campaign Summary') + '…';
      d.line = stepText(run) + (run.elapsed != null ? ' · ' + elapsedText(run.elapsed) : '') + (Number.isFinite(run.eta) ? ' · about ' + elapsedText(run.eta) + ' left' : '');
    } else if (run.status === 'done') {
      d.title = (kindLabel(run) || 'Campaign Summary') + ' ready';
      d.line = 'Finished in ' + elapsedText(run.elapsed) + (run.entity_url ? '. It is a GM-only note, pinned under “Summaries”.' : '.');
    } else if (run.status === 'cancelled') {
      d.title = (kindLabel(run) || 'Campaign summary') + ' stopped';
      d.line = 'You stopped it.' + (n(run.saved_chunks) ? ' ' + n(run.saved_chunks) + ' part(s) are saved: Continue picks up from there.' : '');
    } else if (run.status === 'interrupted') {
      d.title = (kindLabel(run) || 'Campaign summary') + ' interrupted';
      d.line = 'The server restarted while it was being written.' + (n(run.saved_chunks) ? ' ' + n(run.saved_chunks) + ' part(s) are saved: Continue picks up from there.' : ' Start it again.');
    } else {
      d.title = (kindLabel(run) || 'Campaign summary') + ' failed';
      d.line = (run.error || 'The model did not answer.') + (n(run.saved_chunks) ? ' ' + n(run.saved_chunks) + ' part(s) are saved: Continue retries from there.' : '');
    }
    if (n(run.unsupported) > 0) d.warning = n(run.unsupported) + ' name(s) to check' + (Array.isArray(run.unsupported_names) && run.unsupported_names.length ? ': ' + run.unsupported_names.slice(0, 8).join(', ') : '');
    return d;
  }

  // Does the box come back when the page opens? A running job always; a finished or stopped one for a day, unless it was dismissed.
  function shouldShow(run, nowSec, dismissedId) {
    if (!run) return false;
    if (run.status === 'running') return true;
    if (dismissedId != null && Number(dismissedId) === Number(run.id)) return false;
    const at = n(run.finished_at) || n(run.updated_at);
    return nowSec - at <= DAY;
  }

  // Milliseconds until the next poll: about every 1.5 s, slower after failures (1.5, 3, 6, 12, 15 s).
  function pollDelay(failures) {
    if (!failures) return 1500;
    return Math.min(15000, 1500 * Math.pow(2, Math.min(failures, 4)));
  }

  // The body of POST .../summary from the dialog's fields.
  function requestBody(form, windowTokens) {
    const detail = ['short', 'standard', 'detailed'].indexOf(form && form.detail) >= 0 ? form.detail : 'standard';
    const body = { detail, focus: String((form && form.focus) || '').trim().slice(0, 1500), media: !(form && form.media === false) };
    const exclude = excludeIds(form);
    if (exclude.length) body.exclude = exclude;
    // the overview is what the server writes when `kind` is missing
    if (form && KINDS.some((k) => k[0] === form.kind) && form.kind !== 'overview') body.kind = form.kind;
    if (windowTokens > 0) body.window = Math.round(windowTokens);
    return body;
  }

  // "6 parts, 5 already done from the last run, about 2 min (rough)"
  function estimateText(est) {
    if (!est) return '';
    const parts = n(est.chunks), reuse = n(est.reusable_chunks);
    let t = parts + (parts === 1 ? ' part' : ' parts');
    if (reuse > 0) t += ', ' + reuse + ' already done from the last run';
    if (n(est.est_seconds) > 0) t += ', about ' + elapsedText(est.est_seconds) + ' (rough)';
    if (est.too_many_chunks) t += '. This is more than one run can read: leave out some pins';
    return t;
  }

  // "Changed since the last summary: 2 pins added, 1 removed; Mara, Old Keep edited" or ''
  function changedText(est) {
    const c = est && est.changed_since_last;
    if (!c) return '';
    const bits = [];
    if (n(c.pins_added)) bits.push(n(c.pins_added) + ' pin(s) added');
    if (n(c.pins_removed)) bits.push(n(c.pins_removed) + ' removed');
    const names = Array.isArray(c.entities_changed) ? c.entities_changed.slice(0, 6).map((e) => e.title) : [];
    if (names.length) bits.push(names.join(', ') + ' edited');
    return bits.length ? 'Changed since the last summary: ' + bits.join('; ') : 'Nothing changed since the last summary.';
  }

  // the pin ids to leave out (positive integers, at most 1,000)
  function excludeIds(form) {
    const raw = form && Array.isArray(form.exclude) ? form.exclude : [];
    return raw.map(Number).filter((i) => Number.isInteger(i) && i > 0).slice(0, 1000);
  }

  // the query of GET .../summary/estimate from the dialog's fields
  function estimateQuery(form) {
    const q = new URLSearchParams();
    q.set('detail', ['short', 'standard', 'detailed'].indexOf(form && form.detail) >= 0 ? form.detail : 'standard');
    q.set('media', form && form.media === false ? '0' : '1');
    const focus = String((form && form.focus) || '').trim().slice(0, 1500);
    if (focus) q.set('focus', focus);
    const exclude = excludeIds(form);
    if (exclude.length) q.set('exclude', exclude.join(','));
    return q.toString();
  }

  // What to announce when the page was hidden while the run changed: only running -> done and running -> error are news (null otherwise)
  function announce(prevStatus, run) {
    if (prevStatus !== 'running' || !run || (run.status !== 'done' && run.status !== 'error')) return null;
    const name = kindLabel(run) || 'Campaign summary';
    if (run.status === 'done') return { tag: 'summary', title: name + ' ready', body: 'Open the Campaign Room to read it.', vibrate: [80], pageTitle: '✓ Summary ready — Campaign Room' };
    return { tag: 'summary', title: name + ' failed', body: String(run.error || 'The model did not answer.').slice(0, 140), vibrate: [200, 100, 200], pageTitle: '✗ Summary failed — Campaign Room' };
  }

  const core = { announce, KINDS, kindTitle, estimateText, changedText, estimateQuery, percent, elapsedText, stepText, describe, shouldShow, pollDelay, requestBody };
  if (typeof module !== 'undefined' && module.exports) module.exports = core;
  root.campaignSummaryCore = core;
})(typeof window !== 'undefined' ? window : globalThis);
