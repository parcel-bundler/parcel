<script lang="ts">
	// The count is the page's, bound to this component, so it survives edits to this component:
	// Svelte 5 remounts a component that changes, with fresh local state.
	let { count = $bindable(0) }: { count?: number } = $props();
	const label: string = 'Count';
</script>

<button class="counter" onclick={() => count++}>{label}: {count}</button>

<style>
	.counter {
		font: inherit;
		padding: 0.25rem 0.75rem;
		border: 2px solid #ff3e00;
		border-radius: 4px;
		background: white;
	}
</style>
