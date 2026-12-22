import assert from 'assert';
import path from 'path';
import {bundle, run} from '@parcel/test-utils';

describe('CommonJS scope hoisting', function () {
  it('keeps ordinary property reads for unassigned CommonJS exports', async function () {
    let b = await bundle(
      path.join(
        __dirname,
        '/integration/scope-hoisting/commonjs/read-unassigned-export/entry.cjs',
      ),
      {
        defaultTargetOptions: {
          context: 'node',
          outputFormat: 'commonjs',
          shouldScopeHoist: true,
        },
      },
    );

    assert.deepEqual(await run(b), [
      [undefined, undefined, '[object Object]'],
      undefined,
      false,
      false,
    ]);
  });
});
