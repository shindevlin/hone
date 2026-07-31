const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const html = fs.readFileSync(path.join(__dirname, '..', 'docs', 'honest-ledger.html'), 'utf8');

test('dashboard is a self-contained read-only /api/supply client', () => {
  assert.match(html, /\/api\/supply/);
  assert.doesNotMatch(html, /<(script|link)[^>]+(?:src|href)=["']https?:/i);
  assert.doesNotMatch(html, /localStorage|sessionStorage|indexedDB/);
  assert.doesNotMatch(html, /method\s*:\s*["'](?:POST|PUT|PATCH|DELETE)/i);
  assert.match(html, /cache:\s*['"]no-store['"]/);
});

test('dashboard names every required supply field and the fixed cap', () => {
  for (const field of ['total_supply','headroom','recycle_fund','recycled_cumulative','treasury','testnet_fund','circulating','over_cap']) {
    assert.ok(html.includes(field), `missing ${field}`);
  }
  assert.match(html, /42_000_000/);
  assert.match(html, /42,000,000 HONE/);
});
