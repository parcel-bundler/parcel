import {left} from './route';
import {load} from './ignored';
export default async () => [await load(), ...(await left())];
