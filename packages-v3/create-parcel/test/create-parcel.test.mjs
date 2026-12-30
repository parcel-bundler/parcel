import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {test} from 'node:test';

// Run after `yarn gulp` builds the CLI.
test('creates an app with the complete initial git commit message', t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'create-parcel-'));
  t.after(() => fs.rmSync(dir, {recursive: true, force: true}));

  const cli = path.join(dir, 'cli');
  const template = path.join(cli, 'templates', 'vanilla');
  fs.mkdirSync(path.join(cli, 'lib'), {recursive: true});
  fs.mkdirSync(template, {recursive: true});
  fs.copyFileSync(
    new URL('../lib/create-parcel.js', import.meta.url),
    path.join(cli, 'lib', 'create-parcel.js'),
  );
  fs.writeFileSync(path.join(cli, 'package.json'), '{"type":"module"}');
  // Use a dependency-free template so npm install can run completely offline.
  fs.writeFileSync(
    path.join(template, 'package.json'),
    '{"name":"parcel-test-app","version":"0.0.0","private":true}',
  );
  fs.writeFileSync(path.join(template, 'gitignore'), 'node_modules/\n');
  const gitConfig = path.join(dir, 'gitconfig');
  fs.writeFileSync(gitConfig, '');
  const npmConfig = path.join(dir, 'npmrc');
  fs.writeFileSync(npmConfig, '');

  const env = {
    ...process.env,
    GIT_CONFIG_GLOBAL: gitConfig,
    GIT_CONFIG_NOSYSTEM: '1',
    GIT_CONFIG_COUNT: '0',
    GIT_AUTHOR_NAME: 'Parcel Test',
    GIT_AUTHOR_EMAIL: 'parcel-test@example.invalid',
    GIT_COMMITTER_NAME: 'Parcel Test',
    GIT_COMMITTER_EMAIL: 'parcel-test@example.invalid',
    npm_config_user_agent: 'npm/10',
    npm_config_userconfig: npmConfig,
    npm_config_offline: 'true',
    npm_config_cache: path.join(dir, 'npm-cache'),
  };
  const created = spawnSync(
    process.execPath,
    [path.join(cli, 'lib', 'create-parcel.js'), 'vanilla', 'app'],
    {cwd: dir, env, encoding: 'utf8'},
  );
  assert.equal(created.status, 0, created.stderr);
  assert.match(created.stdout, /Your new app is ready!/);

  const options = {cwd: path.join(dir, 'app'), env, encoding: 'utf8'};
  const commit = spawnSync('git', ['log', '-1', '--format=%s'], options);
  assert.equal(commit.status, 0, commit.stderr);
  assert.equal(commit.stdout.trim(), 'Initial commit from create-parcel');
  const status = spawnSync('git', ['status', '--porcelain'], options);
  assert.equal(status.status, 0, status.stderr);
  assert.equal(status.stdout, '');
});
