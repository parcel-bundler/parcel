<script lang="ts">
	import { page } from '$app/state';

	let { children } = $props();
</script>

<nav>
	<a href="/" aria-current={page.url.pathname === '/'}>Home</a>
	<a href="/about" aria-current={page.url.pathname === '/about'}>About</a>
	<a href="/posts" aria-current={page.url.pathname.startsWith('/posts')}>Posts</a>
</nav>

<main>
	{@render children()}
</main>

<style>
	nav {
		display: flex;
		gap: 1rem;
		padding: 1rem;
		border-bottom: 1px solid #ddd;
	}
	a[aria-current='true'] {
		font-weight: bold;
	}
	main {
		padding: 1rem;
		font-family: system-ui, sans-serif;
	}
</style>
