// Types for a define, which is still replaced.
declare const __SERVER__: boolean;
declare const __CONFIG__: {name: string} | undefined;

if (__SERVER__) {
  console.log('CLIENT_HAS_SERVER_CODE');
}
console.log(import.meta.env.APP_NAME + '-name', typeof __CONFIG__);
