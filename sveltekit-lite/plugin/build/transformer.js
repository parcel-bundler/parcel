// Replaces `import.meta.dirname` in SvelteKit's build-time code with the directory of the file as
// written, which is what it reads in Node. Parcel doesn't provide `import.meta.dirname`. Kit uses
// it to find its runtime and its default error page, which the plugin passes explicitly.
import {Transformer} from '@parcel/plugin';
import path from 'path';

export default new Transformer({
  transform({asset}) {
    let source = asset.getCode();
    if (source.includes('import.meta.dirname')) {
      asset.setCode(
        source.replaceAll('import.meta.dirname', JSON.stringify(path.dirname(asset.filePath))),
      );
    }
  },
});
