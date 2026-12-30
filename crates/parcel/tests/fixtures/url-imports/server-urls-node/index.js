import imported from 'url:./test.txt';
import attribute from './test.txt' with {type: 'url'};
import {readFileSync} from 'fs';
import {fileURLToPath} from 'url';

const file = new URL('./test.txt', import.meta.url);
const name = url => url.split('/').slice(0, -1).join('/');
output = {
  imported: name(imported),
  attribute: name(attribute),
  file: readFileSync(fileURLToPath(file), 'utf8').trim(),
};
