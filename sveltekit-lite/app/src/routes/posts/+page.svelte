<script lang="ts">
	import { enhance } from '$app/forms';
	import type { PageProps } from './$types';

	let { data, form }: PageProps = $props();
</script>

<h1>{data.heading}</h1>
<p>{data.posts.length} posts</p>

<form method="POST" action="?/create" use:enhance>
	<label>Title <input name="title" value={form?.title ?? ''} /></label>
	<label>Body <input name="body" /></label>
	<button>Add post</button>
</form>

{#if form?.missing}
	<p class="error">A title is required.</p>
{/if}
{#if form?.created}
	<p class="created">Created <a href="/posts/{form.created}">{form.created}</a></p>
{/if}
