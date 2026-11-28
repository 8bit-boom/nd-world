'use strict';

(function () {
  var page = document.getElementById('direct-interactions-page');
  if (!page) return;

  var error = document.getElementById('di-error');

  function showError(message) {
    if (!error) return;
    error.textContent = message || 'Request failed';
    error.style.display = 'block';
  }

  function clearError() {
    if (!error) return;
    error.textContent = '';
    error.style.display = 'none';
  }

  function operationId(prefix) {
    var random = '';
    try {
      var bytes = new Uint32Array(2);
      crypto.getRandomValues(bytes);
      random = Array.prototype.map.call(bytes, function (n) {
        return n.toString(16).padStart(8, '0');
      }).join('');
    } catch (e) {
      random = String(Date.now()) + '-' + String(Math.random()).slice(2, 10);
    }
    return prefix + '-' + random;
  }

  function positiveId(form, name, required) {
    var value = String(form.elements[name].value || '').trim();
    if (!value) {
      if (required) throw new Error(name + ' is required');
      return null;
    }
    if (!/^[0-9]{1,15}$/.test(value) || Number(value) <= 0) {
      throw new Error(name + ' must be a positive integer');
    }
    return Number(value);
  }

  async function request(method, path, body) {
    var options = {
      method: method,
      credentials: 'same-origin',
      cache: 'no-store',
      headers: { 'Accept': 'application/json' },
    };
    if (body !== undefined) {
      options.headers['Content-Type'] = 'application/json';
      options.body = JSON.stringify(body);
    }
    var response = await fetch(path, options);
    var text = await response.text();
    var data = {};
    if (text) {
      try { data = JSON.parse(text); } catch (e) { data = { detail: text }; }
    }
    if (!response.ok) {
      throw new Error(data.detail || ('Request failed (' + response.status + ')'));
    }
    return data;
  }

  function addButton(container, label, action, id, revision) {
    var button = document.createElement('button');
    button.type = 'button';
    button.textContent = label;
    button.dataset.action = action;
    button.dataset.id = String(id);
    button.dataset.revision = String(revision);
    button.style.marginRight = '.35rem';
    container.appendChild(button);
  }

  function renderInteractions(data) {
    var list = document.getElementById('di-list');
    if (!list) return;
    list.textContent = '';
    var rows = data && Array.isArray(data.interactions) ? data.interactions : [];
    if (!rows.length) {
      var empty = document.createElement('p');
      empty.textContent = 'No private interactions';
      empty.style.color = 'var(--text-dim)';
      list.appendChild(empty);
      return;
    }
    rows.forEach(function (row) {
      var card = document.createElement('div');
      card.style.border = '1px solid var(--border)';
      card.style.borderRadius = '4px';
      card.style.padding = '.55rem';
      var title = document.createElement('div');
      title.textContent = row.kind + ' · ' + row.status + ' · rev ' + row.revision;
      title.style.fontWeight = 'bold';
      card.appendChild(title);
      if (row.body) {
        var body = document.createElement('pre');
        body.textContent = JSON.stringify(row.body, null, 2);
        body.style.whiteSpace = 'pre-wrap';
        body.style.margin = '.35rem 0';
        body.style.fontSize = '.78rem';
        card.appendChild(body);
      }
      var actions = document.createElement('div');
      if (row.kind === 'whisper' || row.kind === 'secret_roll') {
        addButton(actions, 'Read', 'read', row.id, row.revision);
      }
      if (row.status === 'pending') {
        addButton(actions, 'Cancel', 'cancel', row.id, row.revision);
        if (row.kind === 'trade') {
          addButton(actions, 'Accept', 'accept', row.id, row.revision);
          addButton(actions, 'Decline', 'decline', row.id, row.revision);
        }
      }
      card.appendChild(actions);
      list.appendChild(card);
    });
  }

  function renderPresence(data) {
    var box = document.getElementById('di-presence');
    if (!box) return;
    box.textContent = '';
    var rows = data && Array.isArray(data.presence) ? data.presence : [];
    if (!rows.length) {
      var empty = document.createElement('span');
      empty.textContent = 'Nobody recently active';
      empty.style.color = 'var(--text-dim)';
      box.appendChild(empty);
      return;
    }
    rows.forEach(function (row) {
      var line = document.createElement('div');
      line.textContent = 'User ' + row.user_id + ' · ' + row.status;
      box.appendChild(line);
    });
  }

  function renderQueue(data) {
    var box = document.getElementById('di-gm-queue');
    if (!box) return;
    box.textContent = '';
    var rows = data && Array.isArray(data.queue) ? data.queue : [];
    if (!rows.length) {
      var empty = document.createElement('span');
      empty.textContent = 'Queue is empty';
      empty.style.color = 'var(--text-dim)';
      box.appendChild(empty);
      return;
    }
    rows.forEach(function (row) {
      var card = document.createElement('div');
      card.style.border = '1px solid var(--border)';
      card.style.borderRadius = '4px';
      card.style.padding = '.45rem';
      var title = document.createElement('div');
      title.textContent = '#' + row.interaction_id + ' · ' + row.status + ' · rev ' + row.revision;
      card.appendChild(title);
      if (row.status === 'queued') {
        addButton(card, 'Claim', 'queue_claim', row.interaction_id, row.revision);
      } else if (row.status === 'claimed') {
        addButton(card, 'Release', 'queue_release', row.interaction_id, row.revision);
        addButton(card, 'Resolve', 'queue_resolve', row.interaction_id, row.revision);
      }
      box.appendChild(card);
    });
  }

  async function refresh() {
    try {
      clearError();
      var interactions = await request('GET', '/api/direct-interactions');
      renderInteractions(interactions);
      var presence = await request('GET', '/api/direct-interactions/presence');
      renderPresence(presence);
      var queue = document.getElementById('di-gm-queue');
      if (queue) {
        var q = await request('GET', '/api/direct-interactions/gm/queue');
        renderQueue(q);
      }
    } catch (e) {
      showError(e.message);
    }
  }

  var whisper = document.getElementById('di-whisper-form');
  if (whisper) whisper.addEventListener('submit', async function (event) {
    event.preventDefault();
    try {
      clearError();
      var target = positiveId(whisper, 'target_user_id', false);
      var body = {
        kind: 'whisper',
        operation_id: operationId('whisper'),
        revision: 0,
        text: whisper.elements.text.value.trim(),
      };
      if (whisper.elements.to_gm.checked) body.to_gm = true;
      else if (target) body.target_user_id = target;
      else throw new Error('Choose a target or GM queue');
      await request('POST', '/api/direct-interactions/whisper', body);
      await refresh();
      whisper.elements.text.value = '';
    } catch (e) {
      showError(e.message);
    }
  });

  var secret = document.getElementById('di-secret-roll-form');
  if (secret) secret.addEventListener('submit', async function (event) {
    event.preventDefault();
    try {
      clearError();
      var target = positiveId(secret, 'target_user_id', false);
      var body = {
        kind: 'secret_roll',
        operation_id: operationId('secret-roll'),
        revision: 0,
        notation: secret.elements.notation.value.trim(),
        label: secret.elements.label.value.trim(),
      };
      if (secret.elements.to_gm.checked) body.to_gm = true;
      else if (target) body.target_user_id = target;
      else throw new Error('Choose a target or GM queue');
      await request('POST', '/api/direct-interactions/secret-roll', body);
      await refresh();
    } catch (e) {
      showError(e.message);
    }
  });

  var trade = document.getElementById('di-trade-form');
  if (trade) trade.addEventListener('submit', async function (event) {
    event.preventDefault();
    try {
      clearError();
      var partyId = positiveId(trade, 'party_id', true);
      var target = positiveId(trade, 'target_user_id', true);
      var fromCharacter = positiveId(trade, 'from_character_id', true);
      var toCharacter = positiveId(trade, 'to_character_id', true);
      var offered = JSON.parse(trade.elements.offered_items.value || '[]');
      var requested = JSON.parse(trade.elements.requested_items.value || '[]');
      if (!Array.isArray(offered) || !Array.isArray(requested)) {
        throw new Error('Offered and requested items must be JSON arrays');
      }
      await request('POST', '/api/direct-interactions/trade', {
        kind: 'trade',
        operation_id: operationId('trade'),
        revision: 0,
        party_id: partyId,
        target_user_id: target,
        from_character_id: fromCharacter,
        to_character_id: toCharacter,
        offered_items: offered,
        requested_items: requested,
      });
      await refresh();
    } catch (e) {
      showError(e.message);
    }
  });

  var presenceStatus = document.getElementById('di-presence-status');
  if (presenceStatus) presenceStatus.addEventListener('change', async function () {
    try {
      clearError();
      await request('POST', '/api/direct-interactions/presence', {
        status: presenceStatus.value,
        revision: 0,
        operation_id: operationId('presence'),
      });
      await refresh();
    } catch (e) {
      showError(e.message);
    }
  });

  page.addEventListener('click', async function (event) {
    var button = event.target.closest && event.target.closest('button[data-action]');
    if (!button) return;
    var action = button.dataset.action;
    var id = Number(button.dataset.id);
    var revision = Number(button.dataset.revision);
    if (!/^[0-9]{1,15}$/.test(String(id)) || !(revision >= 0)) return;
    try {
      clearError();
      if (action === 'queue_claim') {
        await request('POST', '/api/direct-interactions/gm/queue/' + id + '/claim', {
          revision: revision,
          operation_id: operationId('queue-claim'),
        });
      } else if (action === 'queue_release') {
        await request('POST', '/api/direct-interactions/gm/queue/' + id + '/release', {
          revision: revision,
          operation_id: operationId('queue-release'),
        });
      } else if (action === 'queue_resolve') {
        await request('POST', '/api/direct-interactions/gm/queue/' + id + '/resolve', {
          revision: revision,
          operation_id: operationId('queue-resolve'),
          status: 'resolved',
        });
      } else if (action === 'read' || action === 'cancel' || action === 'accept' || action === 'decline') {
        await request('POST', '/api/direct-interactions/' + id + '/' + action, {
          revision: revision,
          operation_id: operationId(action),
        });
      }
      await refresh();
    } catch (e) {
      showError(e.message);
    }
  });

  refresh();
  setInterval(refresh, 15000);
})();
