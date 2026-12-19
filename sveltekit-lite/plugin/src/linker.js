// Generates `sveltekit-lite:client-manifest`, which the resolver resolves as linked: for each route
// node, the browser's scripts and stylesheets for its client module (`client-optimized/nodes/N.js`),
// which the server renders as `modulepreload` and stylesheet links, as kit's build does. Only the
// complete bundle graph says what they are.
import {Linker, bundleUrl, code, join} from '@parcel/plugin';
import {generateCloudflareEntry} from 'adapters-lite/cloudflare';
import {CLIENT_MANIFEST} from './shared.js';

export default new Linker({
  generate({dependency, bundleGraph}) {
    if (dependency.specifier !== CLIENT_MANIFEST) {
      return null;
    }
    let entries = [];
    for (let bundle of bundleGraph.getBundles()) {
      if (bundle.type !== 'js' || bundle.target.environment !== 'browser') {
        continue;
      }
      let main = bundle.getMainEntry();
      let match = main && /[\\/]client-optimized[\\/]nodes[\\/](\d+)\.js$/.exec(main.filePath);
      if (!match) {
        continue;
      }
      let group = [bundle, ...bundleGraph.getReferencedBundles(bundle)];
      let scripts = group.filter(b => b.type === 'js');
      let styles = group.filter(b => b.type === 'css');
      entries.push(
        code`  ${match[1]}: {imports: [${join(scripts.map(bundleUrl), ', ')}], stylesheets: [${join(styles.map(bundleUrl), ', ')}]},\n`,
      );
    }
    return {code: code`exports.nodes = {\n${join(entries)}};\n`};
  },
  // The cloudflare preset's wrangler config.
  generateEntry: generateCloudflareEntry,
});
