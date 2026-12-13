import {createFileRoute, useRouter} from '@tanstack/react-router';
import {useState} from 'react';
import {createTodo, getTodos} from '../utils/todos';

export const Route = createFileRoute('/todos')({
  loader: () => getTodos(),
  component: Todos,
});

function Todos() {
  const todos = Route.useLoaderData();
  const router = useRouter();
  const [text, setText] = useState('');
  return (
    <div>
      <h1>Todos</h1>
      <ul id="todos">
        {todos.map((todo, i) => (
          <li key={i}>{todo}</li>
        ))}
      </ul>
      <form
        onSubmit={async event => {
          event.preventDefault();
          await createTodo({data: {text}});
          setText('');
          // Reruns the loaders, which fetch the new list.
          await router.invalidate();
        }}>
        <input id="todo-text" value={text} onChange={event => setText(event.target.value)} />
        <button id="add-todo" type="submit">Add</button>
      </form>
    </div>
  );
}
