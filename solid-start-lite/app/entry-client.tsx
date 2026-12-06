// The browser entry: hydrates the page the server rendered. The router loads each route's module
// when it's first shown.
import {hydrate} from 'framework:client';
import App from './app';

hydrate(() => <App />, document.getElementById('app')!);
