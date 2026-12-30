module.exports = async () => {
  const client = await import('./client');
  const server = await import('./server');
  return [client.render(), await server.load(), client.token === server.token, client.fn === server.fn];
};
