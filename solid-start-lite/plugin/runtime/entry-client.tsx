// The framework's default browser entry, which `framework:entry-client` resolves to when the app
// doesn't have its own `entry-client.tsx`: hydrates the page the server rendered. The router loads each route's module
// when it's first shown.
import {hydrate} from 'framework:client';
import App from 'framework:app';

hydrate(() => <App />, document.getElementById('app')!);
