import {data} from 'react-router';
import {getPost} from '../data/db.server';
import type {Route} from './+types/post';

export function meta({loaderData}: Route.MetaArgs) {
  return [{title: loaderData ? loaderData.post.title : 'Not found'}];
}

export async function loader({params}: Route.LoaderArgs) {
  const post = await getPost(params.postId);
  if (!post) {
    throw data('Post not found', {status: 404});
  }
  return {post};
}

export default function Post({loaderData}: Route.ComponentProps) {
  return (
    <article>
      <h2 id="post-title">{loaderData.post.title}</h2>
      <p>{loaderData.post.body}</p>
    </article>
  );
}

export function ErrorBoundary({error}: Route.ErrorBoundaryProps) {
  return <p id="post-error">This post could not be loaded.</p>;
}
