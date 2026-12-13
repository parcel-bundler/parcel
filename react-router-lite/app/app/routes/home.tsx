import {useState} from 'react';
import type {Route} from './+types/home';

export function meta({}: Route.MetaArgs) {
  return [{title: 'React Router on Parcel'}, {name: 'description', content: 'A demo app'}];
}

export function loader() {
  return {renderedAt: new Date().toISOString()};
}

export default function Home({loaderData}: Route.ComponentProps) {
  const [count, setCount] = useState(0);
  return (
    <main>
      <h1>Welcome to React Router on Parcel</h1>
      <p id="rendered-at">Loaded at {loaderData.renderedAt}</p>
      <button id="counter" onClick={() => setCount(count + 1)}>
        Clicked {count} times
      </button>
    </main>
  );
}
