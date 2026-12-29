(() => {
  'use strict';
  const $ = (id) => document.getElementById(id);
  const params = new URLSearchParams(location.search);

  // Where to go after signing in: '/', plus a `#approval=<id>`, `#activity`, `#turn=<uuid>`, `#tools`, `#tool=<name>`, `#tasks`, `#task=<uuid>`, `#notices` or `#delegated` fragment kept by the app across the redirect.
  function landing() {
    let frag = '';
    try {
      const saved = sessionStorage.getItem('kca.deeplink');
      sessionStorage.removeItem('kca.deeplink');
      // Must stay in sync with deepLinkId, activityLinkId, toolsLinkId, delegatedLink and noticesLink in render.js (checked by a unit test).
      const m = /^#(?:approval=[A-Za-z0-9_-]{1,128}|activity|turn=[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}|tools|tool=[a-z0-9_]{1,64}|tasks|task=[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}|delegated|notices)$/.exec(saved || '');
      if (m) frag = m[0];
    } catch (_) {
      /* storage unavailable */
    }
    return '/' + frag;
  }

  function showError(text) {
    const e = $('login-error');
    e.textContent = text;
    e.hidden = !text;
  }

  if (params.get('reason') === 'expired') {
    const b = $('login-banner');
    b.textContent = 'Your session has ended. Sign in again to continue.';
    b.hidden = false;
  }

  async function init() {
    try {
      const me = await fetch('/api/me', { credentials: 'same-origin' });
      if (me.status === 200 && params.get('reason') !== 'expired') {
        location.replace(landing());
        return;
      }
    } catch (_) {
      /* show the form regardless */
    }
    let methods = null;
    try {
      const r = await fetch('/auth/methods', { credentials: 'same-origin' });
      if (r.ok) methods = await r.json();
    } catch (_) {
      /* handled below */
    }
    if (!methods) {
      showError('Cannot reach the sign-in service. Reload to try again.');
      return;
    }
    $('login-form').hidden = !methods.local;
    $('oidc').hidden = !methods.oidc;
    if (!methods.local && !methods.oidc) showError('No sign-in method is enabled.');
    if (methods.local) $('username').focus();
  }

  $('login-form').addEventListener('submit', async (ev) => {
    ev.preventDefault();
    const btn = $('login-submit');
    btn.disabled = true;
    showError('');
    try {
      const r = await fetch('/auth/login', {
        method: 'POST',
        credentials: 'same-origin',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ username: $('username').value, password: $('password').value }),
      });
      if (r.status === 204) {
        location.replace(landing());
        return;
      }
      let body = null;
      try {
        body = await r.json();
      } catch (_) {
        /* no body */
      }
      const code = body && body.code;
      if (r.status === 401 && code === 'login_failed') showError('Sign-in failed. Check your username and password.');
      else if (r.status === 429) {
        const s = parseInt(r.headers.get('Retry-After'), 10);
        showError('Too many sign-in attempts.' + (s > 0 ? ' Try again in ' + s + ' s.' : ' Try again later.'));
      } else if (r.status === 403 && code === 'local_login_disabled') showError('Password sign-in is not enabled.');
      else if (r.status === 502) showError('kubeclaw is unavailable. Try again shortly.');
      else showError('Sign-in failed (' + r.status + ').');
    } catch (_) {
      showError('Cannot reach the server. Try again.');
    } finally {
      btn.disabled = false;
      $('password').value = '';
    }
  });

  init();
})();
