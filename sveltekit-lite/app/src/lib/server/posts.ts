// Server-only data: `#lib/server` is never imported by code that runs in browsers. The tests check
// that this secret appears in no browser bundle.
export const SECRET = 'sveltekit-lite-server-secret-7f3a9c';

export interface Post {
	slug: string;
	title: string;
	body: string;
}

const posts: Post[] = [
	{ slug: 'hello', title: 'Hello, Parcel', body: 'SvelteKit running on Parcel 3.' },
	{ slug: 'routing', title: 'File routing', body: 'Routes come from src/routes, as usual.' }
];

export function listPosts(): Post[] {
	return posts;
}

export function getPost(slug: string): Post | undefined {
	return posts.find((post) => post.slug === slug);
}

export function addPost(title: string, body: string): Post {
	const slug =
		title
			.toLowerCase()
			.replace(/[^a-z0-9]+/g, '-')
			.replace(/^-|-$/g, '') || `post-${posts.length + 1}`;
	const post = { slug, title, body };
	posts.push(post);
	return post;
}

/** Checked by the server, so the secret is used. */
export function checkSecret(value: string): boolean {
	return value === SECRET;
}
