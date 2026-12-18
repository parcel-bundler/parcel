if (__SERVER__) {
  console.log('CLIENT_HAS_SERVER_CODE');
}
console.log(import.meta.env.APP_NAME + '-name', typeof __CONFIG__);
