// Runs a workerd (Cloudflare Workers) target for `parcel run`, with wrangler's local dev server
// (Miniflare), configured by the project's wrangler config. Code in workerd can't connect to
// Parcel (it can't do I/O outside a request), so this process does: on each update, it reloads
// the worker with the new bundles in place, which is faster than restarting it.
//
// Usage: node workerd-host.mjs <entry> <dist dir> <modules>, where <modules> is JSON listing the ES
// modules (`esm`) and CommonJS modules (`cjs`) in the dist dir that the worker may load.
import {existsSync} from 'node:fs';
import {createRequire} from 'node:module';
import {dirname, join, resolve} from 'node:path';
import {pathToFileURL} from 'node:url';

const entry = resolve(process.argv[1]);
const distDir = resolve(process.argv[2]);
const modules = JSON.parse(process.argv[3]);

let wrangler;
try {
  // The project's wrangler, which the worker is deployed with.
  wrangler = createRequire(entry).resolve('wrangler');
} catch {
  console.error(
    'Running a workerd target needs wrangler. Install it in your project: npm install -D wrangler',
  );
  process.exit(1);
}
const {unstable_startWorker} = await import(pathToFileURL(wrangler).href);

function findConfig(dir) {
  for (;;) {
    for (let name of ['wrangler.jsonc', 'wrangler.json', 'wrangler.toml']) {
      let path = join(dir, name);
      if (existsSync(path)) {
        return path;
      }
    }
    let parent = dirname(dir);
    if (parent === dir) {
      return undefined;
    }
    dir = parent;
  }
}

const port = process.env.PORT ? Number(process.env.PORT) : undefined;
const input = {
  config: findConfig(dirname(entry)) ?? findConfig(process.cwd()),
  entrypoint: entry,
  build: {
    // Parcel already bundled it: the worker loads the entry and the chunks it imports as they are.
    bundle: false,
    findAdditionalModules: true,
    moduleRoot: distDir,
    // Only the worker's own: the dist dir may have files for browsers too. The empty ones replace
    // wrangler's defaults, which would match e.g. the HTML and WebAssembly browsers load.
    moduleRules: [
      {type: 'ESModule', globs: modules.esm},
      {type: 'CommonJS', globs: modules.cjs},
      {type: 'Text', globs: []},
      {type: 'Data', globs: []},
      {type: 'CompiledWasm', globs: []},
    ].map(rule => ({...rule, fallthrough: false})),
  },
  dev: {
    // Parcel tells this process when the bundles change.
    watch: false,
    server: port === undefined ? undefined : {port},
  },
};

const worker = await unstable_startWorker(input);
await worker.ready;

function reload() {
  return new Promise(resolve => {
    let timeout = setTimeout(done, 10000);
    function done() {
      clearTimeout(timeout);
      worker.raw.off?.('reloadComplete', done);
      resolve();
    }
    worker.raw.once('reloadComplete', done);
    // Reads the bundles again and restarts workerd with them. Requests wait for it.
    Promise.resolve(worker.setConfig(input)).catch(err => {
      console.error(err);
      done();
    });
  });
}

const runnerUrl = process.env.PARCEL_HMR_URL;
if (runnerUrl) {
  // Parcel waits for a reply to each update before updating browsers, so that pages they reload
  // are rendered by the new code.
  let ws = new WebSocket(runnerUrl);
  let queue = Promise.resolve();
  ws.onopen = () => ws.send(JSON.stringify({type: 'ready'}));
  ws.onmessage = event => {
    let data = JSON.parse(event.data);
    if (data.type === 'update' || data.type === 'reload') {
      queue = queue.then(reload).then(() => ws.send(JSON.stringify({type: 'updated'})));
    }
  };
}

let stopping = false;
async function stop() {
  if (stopping) {
    return;
  }
  stopping = true;
  await worker.dispose();
  process.exit(0);
}
process.on('SIGTERM', stop);
process.on('SIGINT', stop);
