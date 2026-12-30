new Worker(new URL('./worker.js', import.meta.url));
navigator.serviceWorker.register(new URL('./service.js', import.meta.url));
CSS.paintWorklet.addModule(new URL('./paint.js', import.meta.url));
