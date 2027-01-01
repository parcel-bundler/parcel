function getResource(name) {
  return {
    name,
    [Symbol.dispose]() {},
  };
}

async function connect() {
  return getResource('connection');
}

function run() {
  using file = getResource('file');
  return file.name;
}

async function runAsync() {
  await using connection = await connect();
  return connection.name;
}

run();
runAsync();
