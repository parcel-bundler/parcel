import {createSignal} from 'solid-js';
import type {RouteSectionProps} from '@solidjs/router';
import Layout from '../../components/layout';

export default function Post(props: RouteSectionProps) {
  const [likes, setLikes] = createSignal(0);
  return (
    <Layout>
      <main>
        <h1>Post {props.params.id}</h1>
        <button onClick={() => setLikes(likes() + 1)}>{likes()} likes</button>
      </main>
    </Layout>
  );
}
