// @flow strict-local

import assert from 'assert';
import path from 'path';
import {fsFixture, overlayFS} from '@parcel/test-utils';
import resolveOptions from '../src/resolveOptions';

describe('resolveOptions', function () {
  const rootDir = path.join(__dirname, 'project-root');

  afterEach(async function () {
    await overlayFS.rimraf(rootDir);
  });

  for (let lockfile of [
    'bun.lock',
    'bun.lockb',
    'package-lock.json',
    'pnpm-lock.yaml',
    'yarn.lock',
  ]) {
    it(`uses the folder of the nearest ${lockfile} as the project root`, async function () {
      // The lookup is cached by folder, so each lockfile gets a folder of its own.
      const outerDir = path.join(rootDir, lockfile);
      const appDir = path.join(outerDir, 'app');
      await overlayFS.mkdirp(outerDir);
      await fsFixture(overlayFS, outerDir)`
        yarn.lock:

        app
          index.js:
            console.log('app');
      `;
      await overlayFS.writeFile(path.join(appDir, lockfile), '');

      const options = await resolveOptions({
        entries: path.join(appDir, 'index.js'),
        inputFS: overlayFS,
        outputFS: overlayFS,
      });

      assert.equal(options.projectRoot, appDir);
    });
  }
});
