import {createSignal} from 'solid-js';
import {getCount, increment} from '../server/counter';
import Layout from '../components/layout';

// A server function declared inline. It reads `process.version`, which only the server has.
async function serverInfo(name: string) {
  'use server';
  return `Hello ${name}, from Node ${process.version}`;
}

export default function ServerFunctions() {
  const [count, setCount] = createSignal<number>();
  const [info, setInfo] = createSignal<string>();
  return (
    <Layout>
      <main>
        <h1>Server functions</h1>
        <button onClick={async () => setCount(await increment(1))}>
          Server count: {count() ?? '?'}
        </button>
        <button onClick={async () => setCount(await getCount())}>Refresh</button>
        <button onClick={async () => setInfo(await serverInfo('browser'))}>Ask the server</button>
        <p id="info">{info() ?? ''}</p>
      </main>
    </Layout>
  );
}
