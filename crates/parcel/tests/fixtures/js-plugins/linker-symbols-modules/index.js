import './linked/effect.js';
import {awaited} from './linked/async.js';
import * as commonjs from './linked/commonjs.js';
import * as reexports from './reexports.js';

const {lazy} = await import('./linked/lazy.js');
output = [awaited, commonjs, {...reexports}, lazy, globalThis.effects];
