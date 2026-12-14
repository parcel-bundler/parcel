import {action, token} from './route';
export const invoke = async () => [await action(), token.value];
