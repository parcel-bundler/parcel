// Server-only data. Nothing here may reach a browser bundle: it's only imported by server
// function handlers, which the compiler removes from the browser's copy of their modules.
import '@tanstack/react-start/server-only';

export const SECRET = 'tanstack-start-lite-server-secret-7f3a';

export interface Post {
  id: string;
  title: string;
  body: string;
}

const posts: Post[] = [
  {id: '1', title: 'Parcel 3', body: 'Frameworks as plugins.'},
  {id: '2', title: 'TanStack Start', body: 'Type-safe routing, server functions and SSR.'},
  {id: '3', title: 'QuickJS', body: 'A small JavaScript engine embedded in Parcel.'},
];

const todos: string[] = ['Read the README'];

export function serverGreeting() {
  // The secret stays on the server: only its length is sent.
  return `Hello from the server (secret has ${SECRET.length} characters)`;
}

export function listPosts(): Post[] {
  return posts;
}

export function findPost(id: string): Post | undefined {
  return posts.find(post => post.id === id);
}

export function listTodos(): string[] {
  return todos;
}

export function addTodo(text: string) {
  todos.push(text);
  return todos;
}
