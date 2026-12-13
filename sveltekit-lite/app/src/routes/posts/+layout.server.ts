import { listPosts } from '#lib/server/posts';
import type { LayoutServerLoad } from './$types';

export const load: LayoutServerLoad = () => {
	return {
		posts: listPosts().map(({ slug, title }) => ({ slug, title }))
	};
};
