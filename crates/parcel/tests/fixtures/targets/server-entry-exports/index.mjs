import {handle} from './handler.js';
export * from './more.js';
export {version} from './version.js';
export default {fetch: request => handle(request)};
export const name = 'server';
