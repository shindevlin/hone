/* hone site bar: the same top bar on every page.
 * Pages built on /assets/site.css (meta name="hone-theme" content="auto") follow the
 * system's light or dark setting; content="light" forces a light bar; older pages keep a
 * dark bar until they move over. */
(() => {
  if (document.getElementById('hone-nav')) return;
  const theme = (document.querySelector('meta[name="hone-theme"]') || {}).content || 'dark';
  const auto = theme === 'auto';
  const light = `#hone-nav { --nbs:#f4f2ed; --nb:#f4f2edf2; --nl:#e2ded6; --ni:#16191d; --nd:#565c63; --na:#b4520f;
      backdrop-filter:blur(10px); -webkit-backdrop-filter:blur(10px); }`;
  const css = `
    #hone-nav { --nbs:#101214; --nb:#101214; --nl:#2a2e33; --ni:#eef0f2; --nd:#a7adb4; --na:#f08a3c;
      position:fixed; top:0; left:0; right:0; z-index:9999; height:46px; display:flex; align-items:center; gap:4px;
      padding:0 16px; background:var(--nb); border-bottom:1px solid var(--nl);
      font:500 14px/1 system-ui,-apple-system,"Segoe UI",Roboto,sans-serif; }
    ${auto ? `@media (prefers-color-scheme: light) { ${light} }` : theme === 'light' ? light : ''}
    #hone-nav a { color:var(--nd); text-decoration:none; }
    #hone-nav .hn-logo { display:inline-flex; align-items:center; gap:8px; color:var(--ni); font-weight:700;
      font-size:17px; letter-spacing:.2px; margin-right:14px; }
    #hone-nav .hn-logo svg { width:26px; height:26px; color:var(--na); }
    #hone-nav .hn-links { display:flex; align-items:center; gap:2px; }
    #hone-nav .hn-links a { padding:8px 10px; border-radius:8px; }
    #hone-nav .hn-links a:hover, #hone-nav .hn-links a.on { color:var(--ni); }
    #hone-nav .hn-links a.on { box-shadow: inset 0 -2px 0 var(--na); border-radius:0; }
    #hone-nav .hn-gap { flex:1; }
    #hone-nav .hn-cta { color:var(--na); border:1px solid var(--na); border-radius:999px; padding:7px 14px; white-space:nowrap; }
    #hone-nav .hn-menu { display:none; background:none; border:0; color:var(--ni); font:inherit; padding:8px; margin-left:4px; cursor:pointer; }
    #hone-nav-spacer-block { height:46px; }
    #nav-bar { display:none !important; }
    ${theme === 'dark' ? `:root { --orange:#f08a3c; --orange-dim:rgba(240,138,60,.12); --orange-border:rgba(240,138,60,.3);
      --bg:#101214; --bg2:#181b1e; --bg3:#1f2327; --surface:#181b1e; --card:#181b1e; --border:#2a2e33;
      --text:#eef0f2; --text-muted:#a7adb4; --muted:#a7adb4; --cyan:#7cc4ff;
      --font:system-ui,-apple-system,"Segoe UI",Roboto,sans-serif; --sans:var(--font); }
      body { font-family:var(--font); background-color:var(--bg); }
      h1, h2, h3 { font-family:var(--font); letter-spacing:-.3px; }` : ''}
    @media (max-width: 760px) {
      #hone-nav .hn-menu { display:inline-flex; }
      #hone-nav .hn-links { display:none; position:absolute; top:46px; left:0; right:0; flex-direction:column;
        align-items:stretch; background:var(--nbs); border-bottom:1px solid var(--nl); padding:8px 12px 14px; }
      #hone-nav.open .hn-links { display:flex; }
      #hone-nav .hn-links a { padding:12px 8px; font-size:16px; }
      #hone-nav .hn-links a.on { box-shadow:none; color:var(--na); }
    }`;
  const style = document.createElement('style');
  style.textContent = css;
  document.head.appendChild(style);

  const mark = `<svg viewBox="0 0 100 100" fill="none" stroke="currentColor" stroke-width="6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="50" cy="50" r="44"/><path d="M23 32v36M41 32v36M23 50h18M41 32l20 36V32M61 32h15M61 50h12M61 68h15"/></svg>`;
  const links = [
    ['explorer', '/explorer', p => p.startsWith('/explorer') && !location.hash.startsWith('#sensor')],
    ['devices', '/explorer#sensors', p => p.startsWith('/explorer') && location.hash.startsWith('#sensor')],
    ['live map', '/live', p => p.startsWith('/live') || p.startsWith('/map')],
    ['data', '/data', p => p.startsWith('/data') || p.startsWith('/provide')],
    ['dashboard', '/dashboard', p => p.startsWith('/dashboard')],
    ['run a node', '/run-a-node', p => p.startsWith('/run') || p.startsWith('/setup')],
  ];
  const path = location.pathname.replace(/\.html$/, '');
  const nav = document.createElement('nav');
  nav.id = 'hone-nav';
  nav.setAttribute('aria-label', 'hone');
  nav.innerHTML = `
    <a class="hn-logo" href="/">${mark}<span>hone</span></a>
    <div class="hn-links" id="hn-links">${links.map(([label, href, on]) =>
      `<a href="${href}"${on(path) ? ' class="on" aria-current="page"' : ''}>${label}</a>`).join('')}</div>
    <span class="hn-gap"></span>
    <a class="hn-cta" href="/install">get the app</a>
    <button class="hn-menu" aria-expanded="false" aria-controls="hn-links" aria-label="menu">
      <svg width="20" height="20" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M3 6h14M3 10h14M3 14h14"/></svg></button>`;
  const spacer = document.createElement('div');
  spacer.id = 'hone-nav-spacer-block';
  const body = document.body || document.documentElement;
  body.insertBefore(spacer, body.firstChild);
  body.insertBefore(nav, spacer);
  const btn = nav.querySelector('.hn-menu');
  btn.addEventListener('click', () => {
    const open = nav.classList.toggle('open');
    btn.setAttribute('aria-expanded', String(open));
  });
  window.addEventListener('hashchange', () => {
    const p = location.pathname.replace(/\.html$/, '');
    nav.querySelectorAll('.hn-links a').forEach((a, i) => a.classList.toggle('on', links[i][2](p)));
  });
})();
