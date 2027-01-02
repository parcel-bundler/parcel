import {once} from './utils.js';
export const name = 'chain';
export const getEnv = /* @__PURE__ */ once(() => ({port: 'unused-sentinel'}));
export const getPort = /* @__PURE__ */ once(() => getEnv().port);
export const getUrl = /* @__PURE__ */ once(() => getPort() + '/');
export const getPage = /* @__PURE__ */ once(() => getUrl() + 'page');
