import {createFileRoute} from '@tanstack/react-router';
import {useState} from 'react';
import {getGreeting} from '../utils/greeting';

export const Route = createFileRoute('/')({
  loader: () => getGreeting(),
  component: Home,
});

function Home() {
  const greeting = Route.useLoaderData();
  const [count, setCount] = useState(0);
  return (
    <div>
      <h1>Welcome home</h1>
      <p id="greeting">{greeting}</p>
      <button id="counter" onClick={() => setCount(count + 1)}>
        Clicked {count} times
      </button>
    </div>
  );
}
