<script lang="ts">
	import type { LayoutProps } from './$types';

	let { data, children }: LayoutProps = $props();
</script>

<div class="posts">
	<aside>
		<h2>Posts</h2>
		<ul>
			{#each data.posts as post (post.slug)}
				<li><a href="/posts/{post.slug}">{post.title}</a></li>
			{/each}
		</ul>
	</aside>
	<section>
		{@render children()}
	</section>
</div>

<style>
	.posts {
		display: grid;
		grid-template-columns: 12rem 1fr;
		gap: 2rem;
	}
</style>
