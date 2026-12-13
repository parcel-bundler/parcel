import {createServerFn} from '@tanstack/react-start';
import {z} from 'zod';
import {addTodo, listTodos} from '../server/db';

export const getTodos = createServerFn({method: 'GET'}).handler(async () => listTodos());

// A POST server function, with its input validated by a zod schema on the server.
export const createTodo = createServerFn({method: 'POST'})
  .validator(z.object({text: z.string().min(1)}))
  .handler(async ({data}) => addTodo(data.text));
