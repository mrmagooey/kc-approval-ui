#!/usr/bin/env node
// A pass-through HTTP proxy between kc-approval-ui and the coordinator admin listener, used only by smoke.sh.
//
// It forwards every request unchanged (streams included, so the SSE event stream works) and records exactly one thing:
// the session `token` in the body of a successful `POST /authenticate` response, written (mode 0600) to the file named
// by KCA_TAP_TOKEN_FILE. smoke.sh uses it to check, after the UI's logout, that the very token the UI held is now
// refused upstream. The token is never logged.
//
// Env: KCA_TAP_UPSTREAM (http://127.0.0.1:<9002 forward>), KCA_TAP_PORT, KCA_TAP_TOKEN_FILE.
'use strict';
const http = require('node:http');
const fs = require('node:fs');

const upstream = new URL(process.env.KCA_TAP_UPSTREAM || '');
const port = Number(process.env.KCA_TAP_PORT);
const tokenFile = process.env.KCA_TAP_TOKEN_FILE;
if (!upstream.hostname || !port || !tokenFile) {
  console.error('token-tap: KCA_TAP_UPSTREAM, KCA_TAP_PORT and KCA_TAP_TOKEN_FILE are required');
  process.exit(2);
}

const server = http.createServer((req, res) => {
  const record = req.method === 'POST' && req.url.split('?')[0] === '/authenticate';
  const headers = { ...req.headers, host: upstream.host };
  const up = http.request(
    { host: upstream.hostname, port: upstream.port || 80, method: req.method, path: req.url, headers, agent: false },
    (ures) => {
      res.writeHead(ures.statusCode, ures.headers);
      if (record && ures.statusCode === 200) {
        const chunks = [];
        ures.on('data', (c) => {
          chunks.push(c);
          res.write(c);
        });
        ures.on('end', () => {
          try {
            const t = JSON.parse(Buffer.concat(chunks).toString('utf8')).token;
            if (typeof t === 'string' && t) fs.writeFileSync(tokenFile, t, { mode: 0o600 });
          } catch (_) {
            /* not JSON: nothing to record */
          }
          res.end();
        });
      } else {
        ures.pipe(res);
      }
      ures.on('error', () => res.destroy());
    },
  );
  up.on('error', () => {
    if (!res.headersSent) res.writeHead(502);
    res.end();
  });
  // A browser tab closing ends its event stream: end the upstream request too.
  res.on('close', () => up.destroy());
  req.pipe(up);
});
server.listen(port, '127.0.0.1', () => console.log(`token-tap listening on 127.0.0.1:${port}`));
