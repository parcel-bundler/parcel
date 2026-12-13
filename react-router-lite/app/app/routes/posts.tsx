import {NavLink, Outlet} from 'react-router';
import {getPosts} from '../data/db.server';
import type {Route} from './+types/posts';

export async function loader() {
  const posts = await getPosts();
  return {posts: posts.map(({id, title}) => ({id, title}))};
}

// The parent of the posts' routes: its list stays on the page while the post in the outlet changes.
export default function Posts({loaderData}: Route.ComponentProps) {
  return (
    <div className="posts">
      <h1>Posts</h1>
      <ul>
        {loaderData.posts.map(post => (
          <li key={post.id}>
            <NavLink to={`/posts/${post.id}`}>{post.title}</NavLink>
          </li>
        ))}
      </ul>
      <Outlet />
    </div>
  );
}
