import {notFound} from '@tanstack/react-router';
import {createServerFn} from '@tanstack/react-start';
import {findPost, listPosts} from '../server/db';

export const fetchPosts = createServerFn({method: 'GET'}).handler(async () => {
  return listPosts().map(({id, title}) => ({id, title}));
});

export const fetchPost = createServerFn({method: 'GET'})
  .validator((id: string) => id)
  .handler(async ({data}) => {
    const post = findPost(data);
    if (!post) {
      throw notFound();
    }
    return post;
  });
