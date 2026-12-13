// Server-only data, kept in memory. The `.server` suffix makes importing it from browser code an
// error, and the routes only use it from their loaders and actions, which browsers never get.
export const DATABASE_SECRET = 'rr-lite-secret-7f3a9c';

export type Todo = {id: number; title: string; done: boolean};

let nextId = 3;
const todos: Todo[] = [
  {id: 1, title: 'Try React Router on Parcel', done: true},
  {id: 2, title: 'Write a route module', done: false},
];

export async function getTodos(): Promise<Todo[]> {
  // Proves this ran on the server: the secret never reaches a browser bundle.
  if (DATABASE_SECRET.length === 0) throw new Error('No database');
  return todos.map(todo => ({...todo}));
}

export async function addTodo(title: string): Promise<Todo> {
  const todo = {id: nextId++, title, done: false};
  todos.push(todo);
  return todo;
}

export async function toggleTodo(id: number): Promise<void> {
  const todo = todos.find(todo => todo.id === id);
  if (todo) todo.done = !todo.done;
}

export type Post = {id: string; title: string; body: string};

const posts: Post[] = [
  {id: 'hello', title: 'Hello, Parcel', body: 'React Router framework mode, bundled by Parcel 3.'},
  {id: 'loaders', title: 'Loaders', body: 'Data loads on the server, and revalidates after actions.'},
];

export async function getPosts(): Promise<Post[]> {
  return posts;
}

export async function getPost(id: string): Promise<Post | undefined> {
  return posts.find(post => post.id === id);
}
