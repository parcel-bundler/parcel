import type { Handle } from '@sveltejs/kit';
import { checkSecret, SECRET } from '#lib/server/posts';

export const handle: Handle = async ({ event, resolve }) => {
	const response = await resolve(event);
	response.headers.set('x-powered-by', 'sveltekit-lite');
	response.headers.set('x-secret-ok', String(checkSecret(SECRET)));
	// The tests check that server edits apply without restarting the server.
	const pid = globalThis.process?.pid;
	if (pid) response.headers.set('x-server-pid', String(pid));
	return response;
};
