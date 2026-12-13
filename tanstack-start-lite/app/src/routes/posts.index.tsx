import {createFileRoute} from '@tanstack/react-router';

export const Route = createFileRoute('/posts/')({
  component: () => <p id="select-post">Select a post.</p>,
});
