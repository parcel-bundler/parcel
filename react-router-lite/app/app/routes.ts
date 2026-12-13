import {type RouteConfig, index, layout, route} from '@react-router/dev/routes';

export default [
  index('routes/home.tsx'),
  route('about', 'routes/about.tsx'),
  // A pathless layout: its component wraps its children, and adds nothing to their paths.
  layout('routes/dashboard.tsx', [route('todos', 'routes/todos.tsx')]),
  // A nested route with a dynamic segment, rendered in its parent's <Outlet />.
  route('posts', 'routes/posts.tsx', [
    index('routes/posts-index.tsx'),
    route(':postId', 'routes/post.tsx'),
  ]),
] satisfies RouteConfig;
