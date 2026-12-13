import {Form, useNavigation} from 'react-router';
import {addTodo, getTodos, toggleTodo} from '../data/db.server';
import type {Route} from './+types/todos';

export function meta() {
  return [{title: 'Todos'}];
}

export async function loader() {
  return {todos: await getTodos()};
}

export async function action({request}: Route.ActionArgs) {
  const form = await request.formData();
  if (form.get('intent') === 'toggle') {
    await toggleTodo(Number(form.get('id')));
    return {ok: true};
  }
  const title = String(form.get('title') ?? '').trim();
  if (!title) {
    return {error: 'A todo needs a title'};
  }
  await addTodo(title);
  return {ok: true};
}

export default function Todos({loaderData, actionData}: Route.ComponentProps) {
  const navigation = useNavigation();
  return (
    <main>
      <h1>Todos</h1>
      <ul id="todos">
        {loaderData.todos.map(todo => (
          <li key={todo.id}>
            <Form method="post" style={{display: 'inline'}}>
              <input type="hidden" name="intent" value="toggle" />
              <input type="hidden" name="id" value={todo.id} />
              <button type="submit">{todo.done ? '✓' : '○'}</button>
            </Form>{' '}
            {todo.title}
          </li>
        ))}
      </ul>
      <Form method="post">
        <input name="title" placeholder="New todo" aria-label="New todo" />
        <button type="submit" id="add">
          {navigation.state === 'submitting' ? 'Adding…' : 'Add'}
        </button>
      </Form>
      {actionData && 'error' in actionData ? <p id="error">{actionData.error}</p> : null}
    </main>
  );
}
