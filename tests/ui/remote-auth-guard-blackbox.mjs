import assert from 'node:assert/strict';
import {
  classifyRemoteAuthFailure,
  isRemoteTargetUrl,
  REMOTE_AUTH_ISSUE_TABLE,
} from '../../docs/ui/operators/remote-auth-guard.js';

// Table 1: isRemoteTargetUrl Matrix
const REMOTE_URL_MATRIX = [
  { url: '/api/tasks', pageOrigin: 'http://127.0.0.1:10086', expect: false },
  { url: '/api/tasks', pageOrigin: 'http://localhost:10086', expect: false },
  { url: '/api/tasks', pageOrigin: 'http://100.66.1.82:10086', expect: true },
  { url: 'http://192.168.0.13:10086/api/tasks', pageOrigin: 'http://127.0.0.1:10086', expect: true },
  { url: 'https://ha.example.com/api/tasks', pageOrigin: 'https://ha.example.com', expect: true },
  { url: 'http://127.0.0.1:10087/api/tasks', pageOrigin: 'http://127.0.0.1:10086', expect: true },
];

for (const row of REMOTE_URL_MATRIX) {
  assert.equal(
    isRemoteTargetUrl(row.url, row.pageOrigin),
    row.expect,
    `isRemoteTargetUrl(${row.url}, ${row.pageOrigin})`
  );
}

// Table 2: classifyRemoteAuthFailure Positive & Negative Matrix
const CLASSIFY_MATRIX = [
  {
    name: 'HTTP 401 returns http_401 with token input enabled',
    input: { status: 401, url: 'http://100.66.1.82:10086/api/tasks', error: new Error('HTTP 401') },
    expectKind: 'http_401',
    expectCanSetToken: true,
  },
  {
    name: 'HTTP 403 returns http_403 with token input enabled',
    input: { status: 403, url: 'https://remote.example/api/workspaces', error: new Error('Forbidden') },
    expectKind: 'http_403',
    expectCanSetToken: true,
  },
  {
    name: 'HTML login page returned on /api/* returns auth_redirect',
    input: {
      status: 200,
      contentType: 'text/html; charset=utf-8',
      redirected: true,
      url: 'https://remote.example/api/tasks',
    },
    expectKind: 'auth_redirect',
    expectCanSetToken: false,
  },
  {
    name: 'opaqueredirect response returns auth_redirect',
    input: {
      status: 0,
      responseType: 'opaqueredirect',
      url: 'https://remote.example/api/events',
    },
    expectKind: 'auth_redirect',
    expectCanSetToken: false,
  },
  {
    name: 'TypeError Failed to fetch on remote page returns remote_permission_blocked',
    input: {
      status: 0,
      error: new TypeError('Failed to fetch'),
      url: '/api/workspaces',
      pageOrigin: 'http://100.66.1.82:10086',
    },
    expectKind: 'remote_permission_blocked',
    expectCanSetToken: true,
  },
  {
    name: 'TypeError Failed to fetch on local loopback does NOT trigger remote auth modal',
    input: {
      status: 0,
      error: new TypeError('Failed to fetch'),
      url: '/api/workspaces',
      pageOrigin: 'http://127.0.0.1:10086',
    },
    expectKind: null,
  },
  {
    name: 'HTTP 500 server error is NOT misclassified as auth issue',
    input: {
      status: 500,
      contentType: 'application/json',
      url: 'http://100.66.1.82:10086/api/tasks',
      error: new Error('HTTP 500'),
    },
    expectKind: null,
  },
  {
    name: 'HTTP 200 application/json is NOT an auth issue',
    input: {
      status: 200,
      contentType: 'application/json',
      url: 'http://100.66.1.82:10086/api/tasks',
    },
    expectKind: null,
  },
];

for (const row of CLASSIFY_MATRIX) {
  const res = classifyRemoteAuthFailure(row.input);
  if (row.expectKind === null) {
    assert.equal(res, null, `expected null for: ${row.name}`);
  } else {
    assert.ok(res, `expected issue for: ${row.name}`);
    assert.equal(res.kind, row.expectKind, `kind mismatch for: ${row.name}`);
    assert.equal(res.canSetToken, row.expectCanSetToken, `canSetToken mismatch for: ${row.name}`);
    assert.equal(res.title, REMOTE_AUTH_ISSUE_TABLE[row.expectKind].title);
  }
}

console.log(
  `PASS: remote-auth-guard blackbox matrix (${REMOTE_URL_MATRIX.length} URL rows, ${CLASSIFY_MATRIX.length} classification rows)`
);
