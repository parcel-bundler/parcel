'use strict';

const assert = require('node:assert/strict');
const {spawnSync} = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {test} = require('node:test');

test('launcher forwards arguments and the native executable exit status', t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'parcel launcher-'));
  t.after(() => fs.rmSync(dir, {recursive: true, force: true}));

  const launcher = path.join(dir, 'parcel');
  const platformPackage = path.join(
    dir,
    'node_modules',
    '@parcel',
    `parcel3-${process.platform}-${process.arch}`,
  );
  fs.mkdirSync(platformPackage, {recursive: true});
  fs.copyFileSync(path.join(__dirname, 'launcher.js'), launcher);

  // Use Node as a native executable so this test does not require a Parcel build.
  const binary = path.join(
    platformPackage,
    process.platform === 'win32' ? 'parcel.exe' : 'parcel',
  );
  fs.copyFileSync(process.execPath, binary);
  if (process.platform !== 'win32') fs.chmodSync(binary, 0o755);

  const options = {encoding: 'utf8'};
  const version = spawnSync(process.execPath, [launcher, '--version'], options);
  assert.equal(version.status, 0, version.stderr);
  assert.equal(version.stdout.trim(), process.version);

  const args = ['src/my entry.js', '', 'مسار', 'lib\\', '--flag'];
  const echo = 'console.log(JSON.stringify(process.argv.slice(1)))';
  const forwarded = spawnSync(
    process.execPath,
    [launcher, '-e', echo, '--', ...args],
    options,
  );
  assert.equal(forwarded.status, 0, forwarded.stderr);
  assert.deepEqual(JSON.parse(forwarded.stdout), args);

  const failure = spawnSync(
    process.execPath,
    [launcher, '-e', 'process.exit(23)'],
    options,
  );
  assert.equal(failure.status, 23, failure.stderr);
});
