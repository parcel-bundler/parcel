import {once} from './utils.js';
const base = /* @__PURE__ */ once(() => 'base');
export const list = [/* @__PURE__ */ once(() => base() + ' list')];
export const unused = /* @__PURE__ */ once(() => base() + ' unused-sentinel');
export function read() {
  return list[0]();
}
