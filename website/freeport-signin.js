// Sign in to hone-market without sending a key anywhere (Freeport GAPS 3-4).
// The server hands out a one-time nonce; this page builds the login message itself,
// signs it with the posting key in the browser (WebCrypto Ed25519), and sends only the
// signature. The page never signs text chosen by the server, so a hostile gateway
// cannot get a signature over a ledger entry.
async function honeMarketSignIn(node, username, postingKeyHex) {
  if (!/^[0-9a-f]{64}$/.test(postingKeyHex)) throw new Error('Posting key must be 64 hex characters.');
  if (!(window.crypto && crypto.subtle)) throw new Error('This page needs HTTPS to sign in.');
  var post = function (path, body) {
    return fetch(node + path, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) })
      .then(function (r) { return r.json().catch(function () { return {}; }).then(function (d) { return { ok: r.ok, status: r.status, d: d }; }); });
  };

  var ch = await post('/api/commerce/auth/challenge', { username: username });
  if (!ch.ok) throw new Error(ch.d.error || ('Challenge failed (' + ch.status + ')'));
  var nonce = String(ch.d.nonce || '');
  if (!/^[0-9a-f]{32,64}$/.test(nonce)) throw new Error('Bad challenge from server.');

  // PKCS#8 wrapper for a raw 32-byte Ed25519 seed.
  var pkcs8 = new Uint8Array(48);
  pkcs8.set([0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20]);
  pkcs8.set(postingKeyHex.match(/../g).map(function (h) { return parseInt(h, 16); }), 16);
  var key;
  try {
    key = await crypto.subtle.importKey('pkcs8', pkcs8, { name: 'Ed25519' }, false, ['sign']);
  } catch (e) {
    throw new Error('This browser cannot sign with Ed25519. Please update it.');
  } finally {
    pkcs8.fill(0);
  }
  var message = 'hone-market-login:' + username + ':' + nonce;
  var sig = new Uint8Array(await crypto.subtle.sign('Ed25519', key, new TextEncoder().encode(message)));
  var sigHex = Array.from(sig, function (b) { return b.toString(16).padStart(2, '0'); }).join('');

  var r = await post('/api/commerce/auth/login', { username: username, nonce: nonce, signature: sigHex });
  if (!r.ok) throw new Error(r.d.error || ('Login failed (' + r.status + ')'));
  return r.d;
}
