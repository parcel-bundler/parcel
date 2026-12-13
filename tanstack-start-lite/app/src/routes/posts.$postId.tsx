import {createFileRoute} from '@tanstack/react-router';
import {fetchPost} from '../utils/posts';

export const Route = createFileRoute('/posts/$postId')({
  loader: ({params}) => fetchPost({data: params.postId}),
  component: Post,
});

function Post() {
  const post = Route.useLoaderData();
  return (
    <article>
      <h2 id="post-title">{post.title}</h2>
      <p>{post.body}</p>
    </article>
  );
}
