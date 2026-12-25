sideEffect('entry');
output = import('./lazy.js').then(() => import('./lazy.js')).then(m => m.value);
