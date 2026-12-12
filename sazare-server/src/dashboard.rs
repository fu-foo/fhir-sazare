//! Web dashboard for server status monitoring
//!
//! GET /           — HTML dashboard (when Accept is not application/json)
//! GET /$status    — JSON API for dashboard polling
//!
//! UI text is localized client-side via a small message catalog (default
//! English, auto-detecting Japanese from the browser, switchable). Server API
//! responses (OperationOutcome, etc.) remain English-only.

use crate::AppState;

use axum::{
    extract::{Path, Query, State},
    http::{header, StatusCode},
    response::IntoResponse,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Deserialize, Default)]
pub struct BrowseParams {
    #[serde(default)]
    pub _count: Option<usize>,
    #[serde(default)]
    pub _offset: Option<usize>,
}

/// GET / — serve the HTML dashboard page
pub async fn dashboard_page() -> impl IntoResponse {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        DASHBOARD_HTML,
    )
}

/// GET /$status — JSON status for dashboard polling
pub async fn status_api(
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    // Resource counts
    let counts = state.store.count_by_type().unwrap_or_default();
    let total: i64 = counts.iter().map(|(_, c)| c).sum();
    let resource_counts: Vec<_> = counts
        .into_iter()
        .map(|(rt, count)| json!({"type": rt, "count": count}))
        .collect();

    // Recent audit log entries
    let audit = state.audit.lock().await;
    let recent = audit.recent_entries(20).unwrap_or_default();
    drop(audit);

    let log_entries: Vec<_> = recent
        .into_iter()
        .map(|(ts, op, rt, id, result)| {
            json!({
                "timestamp": ts,
                "operation": op,
                "resourceType": rt,
                "resourceId": id,
                "result": result
            })
        })
        .collect();

    Json(json!({
        "serverName": "sazare",
        "version": env!("CARGO_PKG_VERSION"),
        "fhirVersion": "4.0.1",
        "totalResources": total,
        "resourceCounts": resource_counts,
        "recentActivity": log_entries
    }))
}

/// GET /$browse/{resource_type} — list resources for dashboard
pub async fn browse_list(
    State(state): State<Arc<AppState>>,
    Path(resource_type): Path<String>,
    Query(params): Query<BrowseParams>,
) -> impl IntoResponse {
    // The dashboard pages by 20; cap what a hand-written URL can ask for.
    let count = params._count.unwrap_or(20).min(100);
    let offset = params._offset.unwrap_or(0);

    // The newest first, through the search index: it walks `_lastUpdated` in
    // order and reads a page. (Sorting the table by the JSON's lastUpdated
    // read every resource of the type: minutes at 100M.) The total is the
    // kept count, not a count.
    let query = match sazare_core::SearchQuery::parse_with_registry(
        &format!("_sort=-_lastUpdated&_count={count}&_offset={offset}&_total=none"),
        Some(&resource_type),
        &state.search_param_registry,
    ) {
        Ok(q) => q,
        Err(e) => return Json(json!({"error": e})).into_response(),
    };
    let rt = resource_type.clone();
    let page = crate::with_index_reader(&state, move |st, index| {
        sazare_store::SearchExecutor::new(&st.store, index).search(&rt, &query)
    })
    .await;
    let ids = match page {
        Ok(ids) => ids,
        Err(e) => return Json(json!({"error": e})).into_response(),
    };
    let raw_entries: Vec<(String, Vec<u8>)> = ids
        .into_iter()
        .filter_map(|id| state.store.get(&resource_type, &id).ok().flatten().map(|d| (id, d)))
        .collect();
    let total = state
        .store
        .count_by_type()
        .unwrap_or_default()
        .into_iter()
        .find(|(t, _)| *t == resource_type)
        .map_or(0, |(_, n)| n);

    let entries: Vec<Value> = raw_entries
        .into_iter()
        .filter_map(|(_id, data)| serde_json::from_slice::<Value>(&data).ok())
        .map(|r| {
            json!({
                "id": r.get("id").and_then(|v| v.as_str()).unwrap_or(""),
                "lastUpdated": r.get("meta").and_then(|m| m.get("lastUpdated")).and_then(|v| v.as_str()).unwrap_or(""),
                "resource": r
            })
        })
        .collect();

    Json(json!({
        "total": total,
        "offset": offset,
        "count": count,
        "entries": entries
    })).into_response()
}

/// GET /$browse/{resource_type}/{id} — single resource for dashboard
pub async fn browse_read(
    State(state): State<Arc<AppState>>,
    Path((resource_type, id)): Path<(String, String)>,
) -> impl IntoResponse {
    match state.store.get(&resource_type, &id) {
        Ok(Some(data)) => {
            match serde_json::from_slice::<Value>(&data) {
                Ok(resource) => Json(resource).into_response(),
                Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
            }
        }
        Ok(None) => (StatusCode::NOT_FOUND, Json(json!({"error": "Not found"}))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

/// The tab icon: さざれ石 grown into a rock, moss on top. Shapes, not detail,
/// so it reads at 16 px.
pub const FAVICON_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect width="64" height="64" rx="14" fill="#2c3e50"/><path d="M5 58c0-20 11-38 27-38s27 18 27 38z" fill="#c3cbd1"/><path d="M11 37c4-11 12-19 21-19s17 8 21 19c-6-4-13-6-21-6s-15 2-21 6z" fill="#2ecc71"/></svg>"##;

/// `GET /favicon.svg` (and `/favicon.ico`, which browsers ask for on their
/// own — they take SVG there too).
pub async fn favicon() -> impl IntoResponse {
    (
        [
            (axum::http::header::CONTENT_TYPE, "image/svg+xml"),
            (axum::http::header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        FAVICON_SVG,
    )
}

const DASHBOARD_HTML: &str = r##"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<link rel="icon" type="image/svg+xml" href="/favicon.svg">
<title>sazare FHIR Server</title>
<style>
  * { margin: 0; padding: 0; box-sizing: border-box; }
  body { font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
         background: #f5f5f5; color: #333; line-height: 1.6; }
  .header { background: #2c3e50; color: #fff; padding: 20px 32px; display: flex; align-items: center; }
  .header h1 { font-size: 24px; font-weight: 600; }
  .header .sub { color: #95a5a6; font-size: 14px; margin-top: 4px; }
  .container { max-width: 960px; margin: 24px auto; padding: 0 16px; }
  .card { background: #fff; border-radius: 8px; padding: 20px 24px; margin-bottom: 16px;
          box-shadow: 0 1px 3px rgba(0,0,0,0.1); }
  .card h2 { font-size: 16px; color: #7f8c8d; margin-bottom: 12px; text-transform: uppercase;
             letter-spacing: 0.5px; }
  .status-row { display: flex; align-items: center; gap: 12px; margin-bottom: 8px; }
  .dot { width: 10px; height: 10px; border-radius: 50%; background: #27ae60; }
  .stats { display: grid; grid-template-columns: repeat(auto-fill, minmax(140px, 1fr)); gap: 12px; }
  .stat { background: #f8f9fa; border-radius: 6px; padding: 12px 16px; text-align: center; }
  .stat.clickable { cursor: pointer; transition: background 0.15s, transform 0.15s; }
  .stat.clickable:hover { background: #e8f4fd; transform: translateY(-1px); }
  .stat .num { font-size: 28px; font-weight: 700; color: #2c3e50; }
  .stat .label { font-size: 12px; color: #95a5a6; margin-top: 2px; }
  .hidden { display: none; }
  .gone-note { background: #f8d7da; color: #721c24; padding: 8px 12px; border-radius: 4px; font-size: 13px; margin: 0 0 8px; }
  .back-btn { background: none; border: 1px solid #ddd; border-radius: 4px; padding: 4px 12px;
              cursor: pointer; font-size: 13px; color: #555; margin-right: 12px; }
  .back-btn:hover { background: #f0f0f0; }
  .panel-header { display: flex; align-items: center; margin-bottom: 12px; }
  .panel-header h2 { margin-bottom: 0; }
  .resource-table { width: 100%; border-collapse: collapse; font-size: 13px; }
  .resource-table th { text-align: left; padding: 8px 12px; border-bottom: 2px solid #eee;
                       color: #95a5a6; font-weight: 600; }
  .resource-table td { padding: 6px 12px; border-bottom: 1px solid #f0f0f0; }
  .resource-table tr.clickable-row { cursor: pointer; }
  .resource-table tr.clickable-row:hover { background: #f0f7ff; }
  .json-view { background: #1e1e1e; color: #d4d4d4; padding: 16px; border-radius: 6px;
               font-family: "SF Mono", Menlo, Consolas, monospace; font-size: 13px;
               overflow-x: auto; max-height: 600px; overflow-y: auto; white-space: pre; line-height: 1.5; }
  .json-view .jk { color: #9cdcfe; }
  .json-view .js { color: #ce9178; }
  .json-view .jn { color: #b5cea8; }
  .json-view .jb { color: #569cd6; }
  .json-view .jl { color: #569cd6; }
  .json-view .jp { color: #d4d4d4; }
  .pagination { display: flex; justify-content: space-between; align-items: center;
                margin-top: 12px; font-size: 13px; color: #95a5a6; }
  .pagination button { background: #fff; border: 1px solid #ddd; border-radius: 4px;
                       padding: 4px 14px; cursor: pointer; font-size: 13px; }
  .pagination button:hover { background: #f0f0f0; }
  .pagination button:disabled { opacity: 0.4; cursor: default; }
  .log-table { width: 100%; border-collapse: collapse; font-size: 13px; }
  .log-table th { text-align: left; padding: 8px 12px; border-bottom: 2px solid #eee;
                  color: #95a5a6; font-weight: 600; }
  .log-table td { padding: 6px 12px; border-bottom: 1px solid #f0f0f0; }
  .log-table tr:hover { background: #f8f9fa; }
  .badge { display: inline-block; padding: 2px 8px; border-radius: 4px; font-size: 11px;
           font-weight: 600; }
  .badge.success { background: #d4edda; color: #155724; }
  .badge.error { background: #f8d7da; color: #721c24; }
  .endpoints { font-size: 13px; }
  .endpoints code { background: #f0f0f0; padding: 2px 6px; border-radius: 3px; font-size: 12px; }
  .endpoints li { margin-bottom: 6px; list-style: none; }
  .refresh-note { text-align: center; color: #bbb; font-size: 12px; margin-top: 16px; }
  .primary-btn { background: #2980b9; color: #fff; border: none; border-radius: 6px;
                 padding: 10px 20px; font-size: 14px; cursor: pointer; transition: background 0.15s; }
  .primary-btn:hover { background: #2471a3; }
  .primary-btn:disabled { opacity: 0.5; cursor: default; }
  .search-row { display: flex; gap: 8px; flex-wrap: wrap; align-items: center; }
  .search-row input { border: 1px solid #ddd; border-radius: 4px; padding: 8px 10px; font-size: 14px; }
  .search-row input#search-type { width: 180px; }
  .search-row input#search-query { flex: 1; min-width: 200px; }
  .search-btn { background: #2980b9; color: #fff; border: none; border-radius: 4px;
                padding: 8px 18px; font-size: 14px; cursor: pointer; }
  .search-btn:hover { background: #2471a3; }
  .search-hint { color: #95a5a6; font-size: 12px; margin-top: 8px; }
  .search-url { margin-top: 10px; font-size: 12px; color: #555; }
  .search-url code { background: #f0f0f0; padding: 3px 8px; border-radius: 3px;
                     font-family: "SF Mono", Menlo, Consolas, monospace; word-break: break-all; }
  .chip { display: inline-block; background: #eef3f8; color: #2980b9; border-radius: 12px;
          padding: 2px 10px; font-size: 12px; margin: 2px 4px 2px 0; cursor: pointer; }
  .chip:hover { background: #dceaf6; }
</style>
</head>
<body>

<div class="header">
  <div>
    <h1>sazare</h1>
    <div class="sub" data-i18n="subtitle">Lightweight FHIR R4 Server</div>
  </div>
</div>

<div class="container">
  <div class="card">
    <h2 data-i18n="status.title">Server Status</h2>
    <div class="status-row">
      <div class="dot"></div>
      <span data-i18n="status.running">Running</span>
      <span style="color:#95a5a6; margin-left: auto;" id="version"></span>
    </div>
  </div>

  <div class="card hidden" id="welcome">
    <h2 data-i18n="welcome.title">Getting started</h2>
    <p style="margin-bottom:14px; color:#555;" data-i18n="welcome.body">
      This server is empty. Load a small sample dataset to start exploring patients, vitals, and prescriptions right away.
    </p>
    <button id="demo-btn" class="primary-btn" data-i18n="welcome.btn" onclick="loadDemo()">Load sample data</button>
    <span id="demo-status" style="margin-left:12px; color:#95a5a6; font-size:13px;"></span>
  </div>

  <div class="card">
    <h2 data-i18n="resources.title">Resources</h2>
    <div class="stats" id="stats">
      <div class="stat">
        <div class="num" id="total">-</div>
        <div class="label" data-i18n="resources.total">Total</div>
      </div>
    </div>
  </div>

  <div class="card">
    <h2 data-i18n="search.title">Search</h2>
    <div class="search-row">
      <input id="search-type" list="search-types" data-i18n-ph="search.type" placeholder="Resource type">
      <datalist id="search-types"></datalist>
      <input id="search-query" data-i18n-ph="search.query" placeholder="name=Brown"
             onkeydown="if(event.key==='Enter')runSearch()">
      <button class="search-btn" data-i18n="search.btn" onclick="runSearch()">Search</button>
    </div>
    <div class="search-hint" data-i18n="search.hint">Tip: type a resource type and a parameter, e.g. Patient with name=Shaw. The FHIR URL is shown so you can learn it.</div>
    <div class="search-url hidden" id="search-url"></div>
    <table class="resource-table hidden" id="search-results-table" style="margin-top:10px;">
      <thead><tr><th data-i18n="list.id">ID</th><th data-i18n="list.summary">Summary</th></tr></thead>
      <tbody id="search-results-body"></tbody>
    </table>
  </div>

  <div class="card hidden" id="resource-list">
    <div class="panel-header">
      <button class="back-btn" data-i18n="list.back" onclick="hideResourceList()">&larr; Back</button>
      <h2 id="resource-list-title">Resources</h2>
    </div>
    <table class="resource-table">
      <thead>
        <tr><th data-i18n="list.id">ID</th><th data-i18n="list.updated">Last Updated</th><th data-i18n="list.summary">Summary</th></tr>
      </thead>
      <tbody id="resource-list-body">
      </tbody>
    </table>
    <div class="pagination" id="resource-list-pagination"></div>
  </div>

  <div class="card hidden" id="resource-detail">
    <div class="panel-header">
      <button class="back-btn" data-i18n="detail.back" onclick="hideResourceDetail()">&larr; Back</button>
      <h2 id="resource-detail-title">Resource</h2>
    </div>
    <p class="gone-note hidden" id="resource-detail-gone" data-i18n="detail.gone">Deleted: no longer stored. Last seen:</p>
    <pre class="json-view" id="resource-detail-json"></pre>
  </div>

  <div class="card" id="activity-card">
    <h2 data-i18n="activity.title">Recent Activity</h2>
    <table class="log-table">
      <thead>
        <tr><th data-i18n="activity.time">Time</th><th data-i18n="activity.op">Operation</th><th data-i18n="activity.resource">Resource</th><th data-i18n="activity.result">Result</th></tr>
      </thead>
      <tbody id="logs">
        <tr><td colspan="4" style="color:#bbb" data-i18n="activity.loading">Loading...</td></tr>
      </tbody>
    </table>
  </div>

  <div class="card">
    <h2 data-i18n="endpoints.title">API Endpoints</h2>
    <ul class="endpoints">
      <li><code>GET /metadata</code> CapabilityStatement</li>
      <li><code>GET /{type}?params</code> Search</li>
      <li><code>POST /{type}</code> Create</li>
      <li><code>GET /{type}/{id}</code> Read</li>
      <li><code>PUT /{type}/{id}</code> Update</li>
      <li><code>DELETE /{type}/{id}</code> Delete</li>
      <li><code>GET /{type}/{id}/_history</code> History</li>
      <li><code>POST /{type}/$validate</code> Validate</li>
      <li><code>POST /</code> Bundle (transaction / batch)</li>
      <li><code>GET /$export</code> Export (NDJSON)</li>
      <li><code>POST /$import</code> Import (NDJSON)</li>
    </ul>
  </div>

  <div class="refresh-note" id="refresh-note"></div>
</div>

<script>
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
</script>
</body>
</html>
"##;
