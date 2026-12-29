import plain, {
  'add-numbers' as add,
  logDefault,
  count,
  live,
  setLive,
  dashed,
  commonjs,
  object,
} from './barrel.js';
import * as all from './barrel.js';
import {add as direct} from './log-math.js';
import {cycle} from './log-cycle.js';

const before = live;
setLive(2);
output = [
  plain,
  add(1, 2),
  logDefault('x'),
  count,
  [before, live],
  [dashed, commonjs, object.commonjs],
  direct(3, 4),
  [all.count, all['add-numbers'](5, 6), all.default],
  cycle('a'),
];
