// The dashboard's script (src/dashboard.js, served in the page at /) run with
// `node --test`: a page of its own elements and a server of its own, whose
// answers a test can hold, fail, or make disagree. No browser and no packages:
// the script only reads and writes the elements by id, and fetches.
//
//   node --test sazare-server/tests/dashboard.test.mjs
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

const SCRIPT = readFileSync(new URL('../src/dashboard.js', import.meta.url), 'utf8');
// Hidden in the page as served (src/dashboard.rs).
const HIDDEN_AT_FIRST = ['welcome', 'search-url', 'search-results-table', 'resource-list',
  'resource-detail', 'resource-detail-gone'];

class Element {
  constructor(id) {
    this.id = id;
    this.classes = new Set(HIDDEN_AT_FIRST.includes(id) ? ['hidden'] : []);
    this.classList = {
      add: (c) => this.classes.add(c),
      remove: (c) => this.classes.delete(c),
      contains: (c) => this.classes.has(c),
    };
    this.html = '';
    this.writes = 0; // innerHTML assignments
    this.textContent = '';
    this.dataset = {};
  }
  get innerHTML() { return this.html; }
  set innerHTML(v) { this.html = String(v); this.writes++; }
  scrollIntoView() {}
  setAttribute() {}
  getAttribute() { return null; }
}

// The server: Patients newest first, as /$browse lists them. `total` counts what
// is stored, a page leaves out what isn't readable JSON (as /$browse does):
// unreadable ones are where the count and the page disagree.
class Server {
  constructor() {
    this.patients = new Map(); // id -> { text, at }
    this.clock = 0;
    this.browsed = 0; // /$browse requests
    this.fail = false; // /$browse answers 500
    this.held = null; // /$browse answers wait for release()
    this.stopped = false;
  }
  put(id, family) {
    this.patients.set(id, {
      text: JSON.stringify({ resourceType: 'Patient', id, name: [{ family }] }),
      at: ++this.clock,
    });
  }
  unreadable(id) { this.patients.get(id).text = '{not json'; }
  delete(id) { this.patients.delete(id); }
  release() { const h = this.held; this.held = null; h.forEach((go) => go()); }
  hold() { this.held = []; }

  async fetch(url) {
    if (this.stopped) return new Promise(() => {});
    // Answered a turn later, as a network would: a script asking without end
    // still yields, and the test sees it.
    await new Promise((r) => setImmediate(r));
    const u = new URL(String(url), 'http://sazare');
    if (u.pathname.startsWith('/$browse')) {
      this.browsed++;
      if (this.held) await new Promise((go) => this.held.push(go));
      if (this.fail) return answer(500, { error: 'x' });
    }
    if (u.pathname === '/$status') {
      return answer(200, {
        version: '0', fhirVersion: '4.0.1', totalResources: this.patients.size,
        resourceCounts: [{ type: 'Patient', count: this.patients.size }], recentActivity: [],
      });
    }
    const newest = [...this.patients].sort((a, b) => b[1].at - a[1].at);
    const one = u.pathname.match(/^\/\$browse\/Patient\/(.+)$/);
    if (one) {
      const p = this.patients.get(decodeURIComponent(one[1]));
      return p ? answer(200, p.text) : answer(404, { error: 'gone' });
    }
    if (u.pathname === '/$browse/Patient') {
      const count = Number(u.searchParams.get('_count'));
      const offset = Number(u.searchParams.get('_offset'));
      const entries = newest.slice(offset, offset + count).flatMap(([id, p]) => {
        try { return [{ id, lastUpdated: null, resource: JSON.parse(p.text) }]; } catch { return []; }
      });
      return answer(200, { total: newest.length, entries });
    }
    return answer(404, {});
  }
}

function answer(status, body) {
  const text = typeof body === 'string' ? body : JSON.stringify(body);
  return {
    ok: status >= 200 && status < 300, status,
    text: async () => text, json: async () => JSON.parse(text),
  };
}

// A page with the script loaded and 22 Patients, p00 the oldest.
async function open(n = 22) {
  const server = new Server();
  for (let i = 0; i < n; i++) server.put(pid(i), 'F' + i);
  const elements = new Map();
  const byId = (id) => {
    if (!elements.has(id)) elements.set(id, new Element(id));
    return elements.get(id);
  };
  const document = {
    documentElement: {},
    getElementById: byId,
    querySelectorAll: () => [],
    addEventListener() {},
  };
  const context = vm.createContext({
    document, fetch: (url, opts) => server.fetch(url, opts), setInterval() {},
  });
  vm.runInContext(SCRIPT, context, { filename: 'dashboard.js' });
  await settle();
  const run = (code) => vm.runInContext(code, context);
  return { server, el: byId, run };
}

const pid = (i) => 'p' + String(i).padStart(2, '0');
// Every answer under way given, and what it led to done.
async function settle(turns = 30) {
  for (let i = 0; i < turns; i++) await new Promise((r) => setImmediate(r));
}
const ids = (page) => [...page.el('resource-list-body').innerHTML.matchAll(/data-show-id="([^"]*)"/g)].map((m) => m[1]);
const range = (page) => (page.el('resource-list-pagination').innerHTML.match(/<span>([^<]*)<\/span>/) || [])[1] || '';
const hidden = (page, id) => page.el(id).classList.contains('hidden');
const detail = (page) => page.el('resource-detail-json').innerHTML;

async function refresh(page) {
  await page.run('refresh()');
  await settle();
}

test('an open list follows writes: a delete leaves it, an emptied page goes back', async () => {
  const page = await open();
  await page.run("showResourceList('Patient', 0)");
  let shown = ids(page);
  assert.equal(shown.length, 20);
  assert.equal(shown[0], 'p21', 'newest first');
  assert.match(range(page), /of 22$/);

  page.server.delete('p21');
  await refresh(page);
  shown = ids(page);
  assert.ok(!shown.includes('p21'), 'a deleted resource leaves the open list, no click');
  assert.equal(shown.length, 20);
  assert.match(range(page), /of 21$/);

  await page.run("showResourceList('Patient', 20)");
  assert.deepEqual(ids(page), ['p00'], 'page 2 holds the oldest');
  page.server.delete('p00');
  await refresh(page);
  assert.equal(range(page), '1–20 of 20', 'a page emptied by deletes goes back to the last there is');
});

test('an open resource follows writes: updated, then deleted and said so', async () => {
  const page = await open();
  await page.run("showResourceList('Patient', 0)");
  await page.run("showResource('Patient', 'p05')");
  assert.ok(hidden(page, 'resource-detail-gone'), 'not marked deleted');

  page.server.put('p05', 'Changed');
  await refresh(page);
  assert.match(detail(page), /Changed/, 'an update shows its new contents');

  page.server.delete('p05');
  await refresh(page);
  assert.ok(!hidden(page, 'resource-detail-gone'), 'a deleted resource is said to be');
  assert.match(detail(page), /Changed/, 'its last contents stay');
  assert.ok(!ids(page).includes('p05'), 'and it leaves the list');
});

test('a page empty below its count is asked for once, not again and again', { timeout: 20000 }, async () => {
  const page = await open();
  // The two oldest, alone on page 2, unreadable: the count says 22, the page holds none.
  page.server.unreadable('p00');
  page.server.unreadable('p01');
  await page.run("showResourceList('Patient', 0)");
  page.server.browsed = 0;
  page.run("showResourceList('Patient', 20)");
  await settle(200);
  const asked = page.server.browsed;
  page.server.stopped = true; // ends it either way
  assert.ok(asked <= 2, `${asked} requests for one page`);
});

test('a list closed by Back stays closed', async () => {
  const page = await open(19);
  await page.run("showResourceList('Patient', 0)");
  // A refresh's reading of a page emptied since (page 2 of 19), answered after Back.
  page.server.hold();
  const reading = page.run("showResourceList('Patient', 20, true)");
  await settle();
  page.run('hideResourceList()');
  page.server.release();
  await reading;
  await settle();
  assert.ok(hidden(page, 'resource-list'));
});

test('an unchanged list is left as is; a changed one is written again', async () => {
  const page = await open();
  await page.run("showResourceList('Patient', 0)");
  const body = page.el('resource-list-body');
  const pag = page.el('resource-list-pagination');
  const [rows, pages] = [body.writes, pag.writes];
  await refresh(page);
  assert.equal(body.writes, rows, 'rows not written again (a selection, the row under the pointer)');
  assert.equal(pag.writes, pages, 'pagination not written again');

  page.server.delete('p21');
  await refresh(page);
  assert.ok(!ids(page).includes('p21'));
});

test('a refresh whose reading fails leaves the list and the resource shown', async () => {
  const page = await open();
  await page.run("showResourceList('Patient', 0)");
  await page.run("showResource('Patient', 'p05')");
  const [list, shown] = [page.el('resource-list-body').innerHTML, detail(page)];
  page.server.fail = true;
  await refresh(page);
  assert.equal(detail(page), shown, 'the resource shown kept on a 500');
  assert.equal(page.el('resource-list-body').innerHTML, list, 'the list kept on a 500');
  assert.ok(hidden(page, 'resource-detail-gone'), 'a 500 is not a delete');
});

test('refreshes while a reading is slow add no more readings', async () => {
  const page = await open();
  await page.run("showResourceList('Patient', 0)");
  await page.run("showResource('Patient', 'p05')");
  page.server.browsed = 0;
  page.server.hold();
  for (let i = 0; i < 3; i++) await refresh(page);
  const asked = page.server.browsed;
  page.server.release();
  await settle();
  assert.equal(asked, 2, 'one reading of the list and one of the resource');
});
