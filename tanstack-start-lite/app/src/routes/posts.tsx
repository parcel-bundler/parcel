import {Link, Outlet, createFileRoute} from '@tanstack/react-router';
import {fetchPosts} from '../utils/posts';

// A layout: the list of posts, with the selected post (or the index) rendered in the outlet.
export const Route = createFileRoute('/posts')({
  loader: () => fetchPosts(),
  component: PostsLayout,
});

function PostsLayout() {
  const posts = Route.useLoaderData();
  return (
    <div className="posts">
      <ul>
        {posts.map(post => (
          <li key={post.id}>
            <Link to="/posts/$postId" params={{postId: post.id}}>
              {post.title}
            </Link>
          </li>
        ))}
      </ul>
      <Outlet />
    </div>
  );
}
