<script lang="ts">
	import Counter from '#lib/Counter.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();
	let count = $state(0);
</script>

<h1>{data.greeting}</h1>
<p class="intro">This page's data comes from <code>+page.ts</code>.</p>
<Counter bind:count />
