import {effect} from './memo';
export const load = () => 'impure load';
export default effect(() => 'impure page');
