// Re-exports a namespace by name, like zod's `import * as z from './external.js'; export {z}`.
import * as ns from './impl.js';
export {ns, ns as default};
