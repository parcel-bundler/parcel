import {For, createSignal} from 'solid-js';
import type {RouteSectionProps} from '@solidjs/router';

const frameworks = ['Solid', 'Parcel', 'Oxc'];

export default function Index(props: RouteSectionProps) {
  const [count, setCount] = createSignal(0);
  return (
    <main>
      <h1>Hello from {props.location.pathname}</h1>
      <ul>
        <For each={frameworks}>{name => <li>{name}</li>}</For>
      </ul>
      <button onClick={() => setCount(count() + 1)}>Clicked {count()} times</button>
    </main>
  );
}
