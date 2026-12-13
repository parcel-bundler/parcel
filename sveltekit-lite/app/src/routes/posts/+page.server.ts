import { fail } from '@sveltejs/kit';
import { addPost } from '#lib/server/posts';
import type { Actions, PageServerLoad } from './$types';

export const load: PageServerLoad = () => {
	return { heading: 'All posts' };
};

export const actions: Actions = {
	create: async ({ request }) => {
		const form = await request.formData();
		const title = String(form.get('title') ?? '').trim();
		const body = String(form.get('body') ?? '').trim();
		if (!title) {
			return fail(400, { title, missing: true });
		}
		const post = addPost(title, body);
		return { created: post.slug };
	}
};
