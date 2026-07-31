import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';

const api = fs.readFileSync('rust/hone-node/src/api.rs', 'utf8');
const net = fs.readFileSync('rust/hone-node/src/net.rs', 'utf8');
const linkgit = fs.readFileSync('rust/hone-node/src/linkgit_server.rs', 'utf8');
const sync = fs.readFileSync('rust/hone-node/src/storage_sync.rs', 'utf8');
const manifest = fs.readFileSync('clients/hone-android-native/app/src/main/AndroidManifest.xml', 'utf8');
const submitter = fs.readFileSync('clients/hone-android-native/app/src/main/java/network/hone/app/data/SensorSubmitter.kt', 'utf8');
const keyStore = fs.readFileSync('clients/hone-android-native/app/src/main/java/network/hone/app/data/SigningKeyStore.kt', 'utf8');

function section(source, start, end) {
  const a = source.indexOf(start);
  assert.notEqual(a, -1, `missing section start: ${start}`);
  const b = source.indexOf(end, a + start.length);
  assert.notEqual(b, -1, `missing section end: ${end}`);
  return source.slice(a, b);
}

test('ATTACK: LinkGit REST identity header succeeds when signature is absent', () => {
  const auth = section(linkgit, 'fn require_auth(', 'fn random_id(');
  assert.match(auth, /if let Some\(sig_hex\)/);
  assert.match(auth, /Ok\(account\)/);
  assert.doesNotMatch(auth, /X-HONE-Signature.*required/);
});

test('ATTACK: smart-HTTP push trusts a caller-supplied account name', () => {
  const auth = section(api, 'fn git_auth(', 'fn bearer_account(');
  const receive = section(api, 'async fn git_receive_pack(', '// ── ENS identity handlers');
  assert.match(auth, /strip_prefix\("account "\)/);
  assert.match(receive, /can_write\([^\n]+auth\.as_deref\(\)\)/);
  assert.doesNotMatch(receive, /verify|signature/i);
});

test('ATTACK: bootstrap announcement is an unsigned persistent write with attacker-controlled key parts', () => {
  const handler = section(api, 'async fn post_bootstrap_peer(', '// ── Amount deserializer');
  assert.match(handler, /format!\("peer_announce:\{\}:\{\}"/);
  assert.match(handler, /state_set/);
  assert.doesNotMatch(handler, /signature|signed|check_sig|local_only/i);
});

test('ATTACK: POST limiter retains one map entry per spoofable remote IP indefinitely', () => {
  const limiter = section(api, 'async fn rate_limit_middleware(', 'pub fn router(');
  assert.match(limiter, /map\.entry\(ip\)\.or_default\(\)/);
  assert.doesNotMatch(limiter, /map\.remove\(|map\.retain\(|map\.len\(\)|map\.capacity\(\)/i);
});

test('ATTACK: sensor network diversity trusts forwarding headers from any caller', () => {
  const handler = section(api, 'async fn post_sensor_commit(', 'async fn get_sensor(');
  assert.match(handler, /x-real-ip/);
  assert.match(handler, /x-forwarded-for/);
  assert.doesNotMatch(handler, /trusted.*proxy|proxy.*allow/i);
});

test('ATTACK: sensor auxiliary state is written before ledger signature acceptance', () => {
  const handler = section(api, 'async fn post_sensor_commit(', 'async fn get_sensor(');
  const firstWrite = handler.indexOf('state_set(');
  const authApply = handler.indexOf('apply_and_broadcast');
  assert.ok(firstWrite >= 0 && firstWrite < authApply);
});

test('ATTACK: peer-advertised HTTP endpoint can target RFC1918 services and response is unbounded', () => {
  const derive = net.slice(net.indexOf('fn multiaddr_to_http('));
  assert.doesNotMatch(derive, /is_private\(|10\.|192\.168|172\./);
  assert.match(sync, /resp\.bytes\(\)\.await/);
  assert.doesNotMatch(sync, /content_length|take\(|MAX_.*PACK/i);
});

test('ATTACK: API router has no request body ceiling despite pack and JSON upload routes', () => {
  const router = section(api, 'pub fn router(', '// ── GET handlers');
  assert.doesNotMatch(router, /DefaultBodyLimit|RequestBodyLimitLayer/);
  assert.match(router, /git-receive-pack/);
});

test('ATTACK: Android boundary permits cleartext and stores a raw posting seed', () => {
  assert.match(manifest, /usesCleartextTraffic="true"/);
  assert.match(submitter, /http:\/\/192\.168\./);
  assert.match(keyStore, /owner_posting\.seed/);
  assert.match(keyStore, /writeBytes\(seed\)/);
});
