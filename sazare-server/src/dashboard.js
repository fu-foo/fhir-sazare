// Everything shown here comes from stored resources and the audit log, i.e.
// from API clients: escape it before it goes into HTML. Click targets carry
// their arguments in data-* attributes (never in inline JS).
function esc(v) {
  return String(v == null ? '' : v)
    .replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;').replace(/'/g, '&#39;');
}
document.addEventListener('click', function (ev) {
  const list = ev.target.closest('[data-list-type]');
  if (list && !list.disabled) {
    showResourceList(list.dataset.listType, Number(list.dataset.offset || 0));
    return;
  }
  const row = ev.target.closest('[data-show-type]');
  if (row) showResource(row.dataset.showType, row.dataset.showId);
});
// --- Minimal message catalog keyed by string id (English). ---
const I18N = {
  en: {
    "subtitle": "Lightweight FHIR R4 Server",
    "status.title": "Server Status", "status.running": "Running",
    "welcome.title": "Getting started",
    "welcome.body": "This server is empty. Load a small sample dataset to start exploring patients, vitals, and prescriptions right away.",
    "welcome.btn": "Load sample data", "welcome.loading": "Loading…",
    "resources.title": "Resources", "resources.total": "Total",
    "search.title": "Search", "search.type": "Resource type", "search.query": "name=Brown",
    "search.btn": "Search",
    "search.hint": "Tip: pick a resource type and a parameter, e.g. Patient with name=Brown. The FHIR URL is shown so you can learn it.",
    "search.results": "results", "search.none": "No matches", "search.error": "Search error",
    "activity.title": "Recent Activity", "activity.time": "Time", "activity.op": "Operation",
    "activity.resource": "Resource", "activity.result": "Result",
    "activity.loading": "Loading...", "activity.none": "No activity yet",
    "endpoints.title": "API Endpoints",
    "list.back": "← Back", "list.id": "ID", "list.updated": "Last Updated", "list.summary": "Summary",
    "list.loading": "Loading...", "list.none": "No resources",
    "list.prev": "← Prev", "list.next": "Next →", "list.of": "of",
    "detail.back": "← Back", "detail.gone": "Deleted: no longer stored. Last seen:",
    "footer.auto": "Auto-refreshes every 5 seconds", "footer.updated": "Last updated:",
    "footer.fetchError": "Fetch error", "footer.fetchFailed": "Fetch failed"
  }
};

function t(key) {
  return I18N.en[key] || key;
}

function applyI18n() {
  document.documentElement.lang = 'en';
  document.querySelectorAll('[data-i18n]').forEach(function(el) {
    el.textContent = t(el.getAttribute('data-i18n'));
  });
  document.querySelectorAll('[data-i18n-ph]').forEach(function(el) {
    el.setAttribute('placeholder', t(el.getAttribute('data-i18n-ph')));
  });
}

async function refresh() {
  const noteEl = document.getElementById('refresh-note');
  try {
    const res = await fetch('/$status?_=' + Date.now(), { cache: 'no-store' });
    if (!res.ok) {
      noteEl.textContent = t('footer.fetchError') + ': HTTP ' + res.status + ' (' + new Date().toLocaleTimeString() + ')';
      return;
    }
    const data = await res.json();

    document.getElementById('version').textContent =
      'v' + data.version + ' / FHIR ' + data.fhirVersion;

    // First-run welcome: show the sample-data prompt only while empty.
    const welcome = document.getElementById('welcome');
    if (data.totalResources === 0) welcome.classList.remove('hidden');
    else welcome.classList.add('hidden');

    // Resource type stats
    const statsEl = document.getElementById('stats');
    let statsHtml = '<div class="stat"><div class="num">' + esc(data.totalResources) +
                    '</div><div class="label">' + t('resources.total') + '</div></div>';
    for (const rc of data.resourceCounts) {
      statsHtml += '<div class="stat clickable" data-list-type="' + esc(rc.type) + '">' +
                   '<div class="num">' + esc(rc.count) + '</div><div class="label">' + esc(rc.type) + '</div></div>';
    }
    statsEl.innerHTML = statsHtml;

    // Populate the search type suggestions.
    const dl = document.getElementById('search-types');
    dl.innerHTML = data.resourceCounts.map(rc => '<option value="' + esc(rc.type) + '">').join('');

    // Activity log
    const logsEl = document.getElementById('logs');
    if (data.recentActivity.length === 0) {
      logsEl.innerHTML = '<tr><td colspan="4" style="color:#bbb">' + t('activity.none') + '</td></tr>';
    } else {
      logsEl.innerHTML = data.recentActivity.map(e => {
        const badge = e.result === 'success'
          ? '<span class="badge success">OK</span>'
          : '<span class="badge error">ERR</span>';
        const res = e.resourceType ? (e.resourceType + (e.resourceId ? '/' + e.resourceId : '')) : '';
        const local = new Date(e.timestamp + 'Z').toLocaleString();
        return '<tr><td>' + esc(local) + '</td><td>' + esc(e.operation) +
               '</td><td>' + esc(res) + '</td><td>' + badge + '</td></tr>';
      }).join('');
    }

    noteEl.textContent = t('footer.updated') + ' ' + new Date().toLocaleTimeString();

    // An open list or resource follows the store too (a write or a delete
    // since it was opened), without a click.
    if (isOpen('resource-list') && currentType && !listBusy) {
      listBusy = true;
      showResourceList(currentType, currentOffset, true).finally(() => { listBusy = false; });
    }
    if (isOpen('resource-detail') && detailType && !detailBusy) {
      detailBusy = true;
      showResource(detailType, detailId, true).finally(() => { detailBusy = false; });
    }
  } catch (err) {
    noteEl.textContent = t('footer.fetchFailed') + ': ' + err.message + ' (' + new Date().toLocaleTimeString() + ')';
  }
}

async function loadDemo() {
  const btn = document.getElementById('demo-btn');
  const status = document.getElementById('demo-status');
  btn.disabled = true;
  status.textContent = t('welcome.loading');
  try {
    const res = await fetch('/$demo', { method: 'POST' });
    const data = await res.json();
    if (!res.ok) {
      status.textContent = (data.error || ('HTTP ' + res.status));
      btn.disabled = false;
      return;
    }
    status.textContent = (data.message || 'Loaded') + ' ✓';
    await refresh();
  } catch (err) {
    status.textContent = err.message;
    btn.disabled = false;
  }
}

// --- Search builder: build a FHIR query, show the URL, list results. ---
async function runSearch() {
  const type = (document.getElementById('search-type').value || '').trim();
  const query = (document.getElementById('search-query').value || '').trim();
  if (!type) return;
  const url = '/' + type + (query ? ('?' + query) : '');
  const urlEl = document.getElementById('search-url');
  const tableEl = document.getElementById('search-results-table');
  const bodyEl = document.getElementById('search-results-body');

  urlEl.classList.remove('hidden');
  urlEl.innerHTML = 'GET <code>' + esc(url) + '</code>';
  tableEl.classList.remove('hidden');
  bodyEl.innerHTML = '<tr><td colspan="2" style="color:#bbb">' + t('list.loading') + '</td></tr>';

  try {
    const res = await fetch(url, { headers: { 'Accept': 'application/fhir+json' } });
    const data = await res.json();
    if (!res.ok) {
      const msg = (data.issue && data.issue[0] && data.issue[0].diagnostics) || ('HTTP ' + res.status);
      bodyEl.innerHTML = '<tr><td colspan="2" style="color:#c0392b">' + t('search.error') + ': ' + esc(msg) + '</td></tr>';
      return;
    }
    const entries = (data.entry || []).filter(e => e.search ? e.search.mode === 'match' : true);
    urlEl.innerHTML += ' &middot; <strong>' + esc(data.total != null ? data.total : entries.length) + '</strong> ' + t('search.results');
    if (entries.length === 0) {
      bodyEl.innerHTML = '<tr><td colspan="2" style="color:#bbb">' + t('search.none') + '</td></tr>';
      return;
    }
    bodyEl.innerHTML = entries.map(e => {
      const r = e.resource || {};
      const id = r.id || '-';
      return '<tr class="clickable-row" data-show-type="' + esc(type) + '" data-show-id="' + esc(id) + '">' +
             '<td><code>' + esc(id) + '</code></td><td>' + esc(getSummary(r)) + '</td></tr>';
    }).join('');
  } catch (err) {
    bodyEl.innerHTML = '<tr><td colspan="2" style="color:#c0392b">' + t('search.error') + ': ' + esc(err.message) + '</td></tr>';
  }
}

let currentType = '';
let currentOffset = 0;
const PAGE_SIZE = 20;
// Each list or detail shown, or closed, counts one up: an answer to an
// earlier request (a refresh, a click before) is not shown over a later one,
// nor opens again a panel closed since.
let listShown = 0;
let detailShown = 0;
// A refresh's reading again still running: the next refresh doesn't add
// another (a slow server would otherwise get one more every 5 s).
let listBusy = false;
let detailBusy = false;
let listHtml = '';

function isOpen(id) {
  return !document.getElementById(id).classList.contains('hidden');
}

// `quiet`: the auto-refresh reading an open list again (a resource written or
// deleted meanwhile): no "Loading" in between, the detail left as is, and
// what is shown kept when nothing changed or the reading failed.
async function showResourceList(type, offset, quiet) {
  const shown = ++listShown;
  currentType = type;
  currentOffset = offset || 0;

  const body = document.getElementById('resource-list-body');
  const pag = document.getElementById('resource-list-pagination');
  if (!quiet) {
    listHtml = '';
    document.getElementById('resource-list-title').textContent = type;
    document.getElementById('resource-list').classList.remove('hidden');
    document.getElementById('resource-detail').classList.add('hidden');
    body.innerHTML = '<tr><td colspan="3" style="color:#bbb">' + t('list.loading') + '</td></tr>';
    pag.innerHTML = '';
  }

  try {
    const res = await fetch('/$browse/' + encodeURIComponent(type) + '?_count=' + PAGE_SIZE + '&_offset=' + currentOffset, { cache: 'no-store' });
    if (shown !== listShown) return;
    if (!res.ok) throw new Error('HTTP ' + res.status);
    const data = await res.json();
    if (shown !== listShown) return;
    const entries = data.entries || [];
    const total = data.total || 0;
    // A page emptied by deletes: the last page there still is. Only an
    // earlier one: the count (the store's) and the page (searched, then
    // read) can disagree, and the same page would be asked for again and
    // again.
    const last = Math.floor((total - 1) / PAGE_SIZE) * PAGE_SIZE;
    if (entries.length === 0 && currentOffset > 0 && total > 0 && last < currentOffset) {
      return showResourceList(type, last, quiet);
    }

    let rows;
    if (entries.length === 0) {
      rows = '<tr><td colspan="3" style="color:#bbb">' + t('list.none') + '</td></tr>';
    } else {
      rows = entries.map(e => {
        const id = e.id || '-';
        const updated = e.lastUpdated ? new Date(e.lastUpdated).toLocaleString() : '-';
        const summary = getSummary(e.resource);
        return '<tr class="clickable-row" data-show-type="' + esc(type) + '" data-show-id="' + esc(id) + '">' +
               '<td><code>' + esc(id) + '</code></td><td>' + esc(updated) + '</td><td>' + esc(summary) + '</td></tr>';
      }).join('');
    }

    // Pagination
    const showing = Math.min(currentOffset + PAGE_SIZE, total);
    const pages =
      '<button ' + (currentOffset === 0 ? 'disabled' : 'data-list-type="' + esc(type) + '" data-offset="' + (currentOffset - PAGE_SIZE) + '"') + '>' + t('list.prev') + '</button>' +
      '<span>' + (currentOffset + 1) + '–' + showing + ' ' + t('list.of') + ' ' + esc(total) + '</span>' +
      '<button ' + (currentOffset + PAGE_SIZE >= total ? 'disabled' : 'data-list-type="' + esc(type) + '" data-offset="' + (currentOffset + PAGE_SIZE) + '"') + '>' + t('list.next') + '</button>';
    // Unchanged: left as is (a selection, the row under the pointer).
    if (rows + pages === listHtml) return;
    listHtml = rows + pages;
    body.innerHTML = rows;
    pag.innerHTML = pages;
  } catch (err) {
    if (shown !== listShown || quiet) return;
    body.innerHTML = '<tr><td colspan="3" style="color:#c00">Error: ' + esc(err.message) + '</td></tr>';
  }
}

function getSummary(r) {
  if (r.name && r.name[0]) {
    const n = r.name[0];
    if (n.text) return n.text;
    return [].concat(n.given || []).join(' ') + ' ' + (n.family || '');
  }
  if (r.code && r.code.text) return r.code.text;
  if (r.code && r.code.coding && r.code.coding[0]) return r.code.coding[0].display || r.code.coding[0].code || '';
  if (r.status) return 'status: ' + r.status;
  return '';
}

function highlightJson(obj, indent) {
  indent = indent || 0;
  var pad = '  '.repeat(indent);
  var pad1 = '  '.repeat(indent + 1);
  if (obj === null) return '<span class="jl">null</span>';
  if (typeof obj === 'boolean') return '<span class="jb">' + obj + '</span>';
  if (typeof obj === 'number') return '<span class="jn">' + obj + '</span>';
  if (typeof obj === 'string') {
    var escaped = obj.replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;').replace(/"/g,'&quot;');
    return '<span class="js">"' + escaped + '"</span>';
  }
  if (Array.isArray(obj)) {
    if (obj.length === 0) return '<span class="jp">[]</span>';
    var items = obj.map(function(v) { return pad1 + highlightJson(v, indent + 1); });
    return '<span class="jp">[</span>\n' + items.join('<span class="jp">,</span>\n') + '\n' + pad + '<span class="jp">]</span>';
  }
  var keys = Object.keys(obj);
  if (keys.length === 0) return '<span class="jp">{}</span>';
  var entries = keys.map(function(k) {
    var ek = k.replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;').replace(/"/g,'&quot;');
    return pad1 + '<span class="jk">"' + ek + '"</span><span class="jp">: </span>' + highlightJson(obj[k], indent + 1);
  });
  return '<span class="jp">{</span>\n' + entries.join('<span class="jp">,</span>\n') + '\n' + pad + '<span class="jp">}</span>';
}

let detailType = '';
let detailId = '';
let detailText = '';

// `quiet`: the auto-refresh reading an open resource again; deleted, it is
// said so above what was last shown; failing, what is shown stays.
async function showResource(type, id, quiet) {
  const shown = ++detailShown;
  const pre = document.getElementById('resource-detail-json');
  const gone = document.getElementById('resource-detail-gone');
  if (!quiet) {
    detailType = type;
    detailId = id;
    detailText = '';
    document.getElementById('resource-detail-title').textContent = type + '/' + id;
    document.getElementById('resource-detail').classList.remove('hidden');
    gone.classList.add('hidden');
    pre.textContent = t('list.loading');
    document.getElementById('resource-detail').scrollIntoView({ behavior: 'smooth', block: 'start' });
  }

  try {
    const res = await fetch('/$browse/' + encodeURIComponent(type) + '/' + encodeURIComponent(id), { cache: 'no-store' });
    if (shown !== detailShown) return;
    if (quiet && res.status === 404 && detailText) {
      gone.classList.remove('hidden');
      return;
    }
    if (quiet && !res.ok) return;
    const text = await res.text();
    if (shown !== detailShown) return;
    if (text === detailText) {
      gone.classList.add('hidden');
      return;
    }
    const html = highlightJson(JSON.parse(text), 0);
    gone.classList.add('hidden');
    detailText = text;
    pre.innerHTML = html;
  } catch (err) {
    if (shown !== detailShown || quiet) return;
    pre.textContent = 'Error: ' + err.message;
  }
}

function hideResourceList() {
  listShown++;
  document.getElementById('resource-list').classList.add('hidden');
}

function hideResourceDetail() {
  detailShown++;
  document.getElementById('resource-detail').classList.add('hidden');
}

applyI18n();
refresh();
setInterval(refresh, 5000);
