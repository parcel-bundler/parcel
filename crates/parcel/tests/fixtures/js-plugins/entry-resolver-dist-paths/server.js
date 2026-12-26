import {existsSync} from 'fs';
import {fileURLToPath} from 'url';
import client from './client.js' with {type: 'url', env: 'browser'};

output = existsSync(fileURLToPath(client));
