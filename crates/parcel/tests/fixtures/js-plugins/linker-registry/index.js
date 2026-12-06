import './registry.js';
import './register-shared.js';
import * as client from './client.js' with {env: 'browser'};

export const loadPage = () => import('./register-page.js');
output = globalThis.registered.slice().sort().join(',');
