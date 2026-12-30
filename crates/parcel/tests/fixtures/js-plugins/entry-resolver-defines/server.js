import url from './client.ts' with {type: 'url', env: 'browser'};

export default [__SERVER__, __CONFIG__.name, import.meta.env.APP_NAME, typeof url];
